//! The receiver engine: compare DIR listings, request missing entries with NEED,
//! write DATA records, then apply deferred directory metadata and send DONE.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::ops::Deref;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use xs_wire::io_control::IoControl;
use xs_wire::{Decoder, Encoder, OutputEvent};

use crate::ffi;
use crate::idmap;
use crate::live::Doing;
use crate::memory::Sizes;
use crate::output::Output;
use crate::protocol::{self, bad, decode_err, feature, frame_type, Attrs, Options};
use crate::trash::run::Trash;
use crate::xattr;

use crate::parallel::WritePool;

use super::event::progress_ack;
use super::file::{DestDir, Stat, WRITE_FAILED};
use super::hardlink::{finalize_hardlinks, HardLinks};
use super::moving::Moving;
use super::msg_code;
use super::outbox::{send_fatal, stopped_writer, FrameOut, FrameTx};
use super::twin;

pub(super) mod data;
mod delete;
pub(super) mod dir;
pub(super) mod index;
mod similar;

use data::{
    apply_write, cleanup_partial, data_charge, data_job, drain_writes, finish_ready, process_delta_request, settle, write_job,
    DataState,
};
use dir::{
    apply_final, file_requests, generate, parse_dir, remaining_finals, settle_finals, DirTable, DirectoryBudget, DirectoryCharge,
    Finals, ParsedDir,
};

/// Where a queued file's contents are.
enum Contents {
    /// In a DATA frame, whose records the jobs it holds share.
    Records(Arc<ReceivedData>, std::ops::Range<usize>),
    /// In a file on this machine (a LOCAL record), of this size when it was listed.
    Local(PathBuf, u64),
    /// In a file that this end wrote before (a TWIN record).
    Twin(twin::InPlace, u64),
}

/// One small file (a WHOLE record), or a local source, for a worker to write and publish.
struct WholeJob {
    dir: Arc<DestDir>,
    before: Option<Stat>,
    name: Vec<u8>,
    final_path: PathBuf,
    attrs: Attrs,
    contents: Contents,
    /// Reported once the file is in place.
    event: OutputEvent,
    event_path: Vec<u8>,
    link_key: Option<crate::protocol::HardlinkKey>,
    /// Its listing id and index, for `--remove-source-files`.
    removal: (u32, u32),
}

impl WholeJob {
    /// What a queued job is charged: its bytes, and a page for the syscalls a file costs.
    fn charge(&self) -> usize {
        match &self.contents {
            Contents::Records(_, bytes) => bytes.len() + 4096,
            Contents::Local(..) | Contents::Twin(..) => 4096,
        }
    }

    fn same_dir(&self, other: &WholeJob) -> bool {
        Arc::ptr_eq(&self.dir, &other.dir) || self.dir.path == other.dir.path
    }
}

/// Small files one worker takes from a directory at once.
const DIR_BATCH: usize = 64;
/// The most workers one DATA frame's small files wake.
const WAKE_MOST: usize = 8;
/// How far down the queue a worker looks for more of its directory's files.
const DIR_LOOKAHEAD: usize = 512;

/// The next small file and those queued for its directory, so that one worker fills a
/// directory while the others fill other ones: creating files in one directory from several
/// threads contends for that directory (APFS serializes them), and many trees, this one
/// included, hold a few files to a directory.
fn take_writes(writes: &mut VecDeque<WholeJob>) -> Option<Vec<WholeJob>> {
    let first = writes.pop_front()?;
    let mut batch = vec![first];
    let mut at = 0;
    while at < writes.len().min(DIR_LOOKAHEAD) && batch.len() < DIR_BATCH {
        if writes[at].same_dir(&batch[0]) {
            batch.push(writes.remove(at).unwrap());
        } else {
            at += 1;
        }
    }
    Some(batch)
}

/// Buffer capacity charged to one receive lane until its final writer lets go.
struct ReceiveBudget {
    /// `Sizes::receive_queue`.
    max: usize,
    state: Mutex<ReceiveBudgetState>,
    room: Condvar,
}

#[derive(Default)]
struct ReceiveBudgetState {
    queued: usize,
    closed: bool,
}

impl ReceiveBudget {
    fn new(max: usize) -> Arc<Self> {
        Arc::new(Self { max, state: Mutex::default(), room: Condvar::new() })
    }

    /// Waits for room. A frame larger than the whole budget goes through alone.
    fn reserve(self: &Arc<Self>, bytes: usize) -> Option<ReceiveCredit> {
        let mut state = self.state.lock().unwrap();
        while !state.closed && state.queued != 0 && bytes > self.max.saturating_sub(state.queued) {
            state = self.room.wait(state).unwrap();
        }
        if state.closed {
            return None;
        }
        state.queued += bytes;
        Some(ReceiveCredit { budget: self.clone(), bytes })
    }

    fn close(&self) {
        self.state.lock().unwrap().closed = true;
        self.room.notify_all();
    }
}

struct ReceiveCredit {
    budget: Arc<ReceiveBudget>,
    bytes: usize,
}

impl Drop for ReceiveCredit {
    fn drop(&mut self) {
        self.budget.state.lock().unwrap().queued -= self.bytes;
        self.budget.room.notify_one();
    }
}

struct QueuedData {
    payload: Vec<u8>,
    credit: ReceiveCredit,
}

pub(crate) struct ReceivedData {
    records: Vec<u8>,
    _credit: ReceiveCredit,
}

/// The last writer is done with the frame: the next one is read into its buffer.
impl Drop for ReceivedData {
    fn drop(&mut self) {
        crate::buffers::give(std::mem::take(&mut self.records));
    }
}

impl Deref for ReceivedData {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.records
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    #[test]
    fn receive_credit_follows_the_data_into_the_write_pool() {
        let budget = ReceiveBudget::new(4);
        let frame = Arc::new(ReceivedData { records: vec![1], _credit: budget.reserve(9).unwrap() });
        let writer = frame.clone();
        drop(frame);
        assert_eq!(budget.state.lock().unwrap().queued, 9, "a frame larger than the budget goes through alone");
        drop(writer);
        assert_eq!(budget.state.lock().unwrap().queued, 0);
        budget.close();
        assert!(budget.reserve(1).is_none());
    }
}
/// The text of a fatal message for the sender. A pulling client says it itself and sends only
/// the code: the sender would say it on its stderr, which the connection's end can cut off.
fn said_here(opts: &Options, code: i32, text: String) -> String {
    if opts.am_server {
        return text;
    }
    crate::progress::eprint_code(code, &format!("xs: {text}"));
    String::new()
}

// One per turn of a worker's loop, moved once: its size does not matter.
#[allow(clippy::large_enum_variant)]
enum Job {
    Generate(ParsedDir),
    Data(QueuedData),
    Writes(Vec<WholeJob>),
}

/// The workers' two queues, as the C++ pool's: listings to compare (newest first, so the walk
/// goes deep before wide) and small files to write.
#[derive(Default)]
struct Lanes {
    dirs: VecDeque<ParsedDir>,
    /// DATA frames as they arrived, carrying the lane's buffer reservation.
    frames: VecDeque<QueuedData>,
    writes: VecDeque<WholeJob>,
    write_bytes: usize,
    /// Entries (and the directory itself) in listings parsed but not yet compared: queued
    /// here, waiting in `DirTable::waiting` for their parent, or being compared.
    listed: usize,
    active: usize,
    closed: bool,
}

/// What the frame reader and the receiver's workers share. The reader decodes frames and
/// queues work; workers compare listings, create what is missing, send NEEDs and write files.
/// No lock is held across a file's creation and publication.
pub(super) struct Receiving<'a> {
    opts: &'a Options,
    features: u64,
    dest: &'a Path,
    tx: FrameTx,
    local: Mutex<Option<&'a mut Output>>,
    table: Mutex<DirTable>,
    directory_budget: Arc<DirectoryBudget>,
    /// Directories whose finals wait for their subtree, and the finished ones (R3).
    finals: Arc<Mutex<Finals>>,
    hardlinks: Mutex<HardLinks>,
    created_files: AtomicU64,
    created_dirs: AtomicU64,
    created_links: AtomicU64,
    /// Directories kept in `DirTable::dirs` because files they need are still to come.
    held: AtomicUsize,
    /// Entries removed, by --delete or to make way for another type (DONE's deleted count).
    deleted: AtomicU64,
    /// --delete's extras, removed once every file is in place.
    deletions: Mutex<Vec<(delete::Candidate, DirectoryCharge)>>,
    /// `--detect-renames`: what the destination held when the first new file came.
    moved: OnceLock<similar::Index>,
    /// `--dedup`: the large files that are done, for others to be made from.
    twins: Option<twin::Placed>,
    /// Deletions counted against --max-delete, and whether it stopped them.
    delete_count: AtomicU64,
    delete_limited: AtomicBool,
    /// Each written file's event carries its XXH3-128 (XDO-05.1): a server's when the client
    /// asked (`extended::FILE_DIGESTS`), a client's in `--progress=json`.
    digests: bool,
    /// `--max-delete=N%`: the entries of every destination directory listed, and whether
    /// the source sent anything but directories (an empty source is named as the cause).
    listed_entries: AtomicU64,
    source_has_files: AtomicBool,
    partial_failure: AtomicBool,
    /// For a client that wants to know whether it all fits (UX-U23).
    room: Option<Room>,
    /// Names of types this receiver's options leave out (rsync's "skipping non-regular
    /// file"), reported in order once the listing is done.
    /// Links and special files a plain disk (`Options::plain_disk`) would not have.
    unkept: AtomicU64,
    /// Whether owners or permissions were asked for, which such a disk has neither of.
    modes_asked: bool,
    /// Say when a removable disk has everything.
    says_synced: bool,
    skipped: Mutex<Vec<(Vec<u8>, DirectoryCharge)>>,
    lanes: Mutex<Lanes>,
    data_budgets: Vec<Arc<ReceiveBudget>>,
    sizes: Sizes,
    work: Condvar,
    settled: Condvar,
    /// Threads waiting on `settled`, counted under the `lanes` lock, so that a worker wakes
    /// them only when there are any: each wake is a system call (EXP2-B10).
    settle_waiters: AtomicUsize,
    /// The first worker failure, already sent to the sender as a fatal message.
    failed: Mutex<Option<i32>>,
    /// `--delete` with merge files: each directory's rules (`Receiving::rules_in`).
    rules: Mutex<HashMap<Vec<u8>, Arc<crate::filter::FilterList>>>,
    /// The destination itself stands for a folder of the source, so its own merge file counts.
    root_sent: AtomicBool,
    control: Arc<IoControl>,
    /// Decoding state the reader keeps and DATA records read: xattr values by stream id, and
    /// the sender's id map. (Locked after `data` and `table`.)
    streams: Mutex<xattr::Incoming>,
    ids: Mutex<idmap::Receiver>,
    /// Large files being assembled from chunks, and their write pool. (Locked before `table`.)
    data: Mutex<DataState>,
    progress_bytes: AtomicU64,
    /// `--journal`: the mark to keep on the destination if this run ends cleanly.
    journal: Mutex<Option<Vec<u8>>>,
    /// `--dest-index`: the last clean run's index, and what this run learns for the next.
    index: Option<index::DestIndex>,
    /// A removable destination's filesystem, checked for write errors at the end.
    filesystem: Option<crate::device::Filesystem>,
    /// `--remove-source-files` with `--delay-updates`: what is confirmed once the renames at
    /// the end have gone through.
    removals: Mutex<Vec<(u32, u32)>>,
    /// The second pass of `xs mv`: what this end does for it.
    moving: Option<Moving>,
}

/// REMOVE frames: a count, then a listing id and an index for each entry.
fn send_removals(tx: &FrameTx, entries: &[(u32, u32)]) -> io::Result<()> {
    for chunk in entries.chunks(4096) {
        let mut e = Encoder::new();
        e.var(chunk.len() as u64);
        for &(id, index) in chunk {
            e.var(u64::from(id)).var(u64::from(index));
        }
        tx.send(frame_type::REMOVE, e.bytes)?;
    }
    Ok(())
}

impl Receiving<'_> {
    /// Report one event: a server receiver sends `F_OUTPUT`; a client receiver renders it.
    fn emit(&self, event: OutputEvent) -> io::Result<()> {
        if self.opts.am_server {
            if self.features & feature::OUTPUT != 0 {
                // The field is there whenever it was agreed: null in a dry run.
                let digests = self.opts.extended & xs_wire::consts::extended::FILE_DIGESTS != 0;
                let event = crate::charset::event_to_wire(self.opts, event);
                self.tx.send(frame_type::OUTPUT, event.encode_with(self.features, digests).payload)?;
            }
        } else if let Some(local) = self.local.lock().unwrap().as_deref_mut() {
            local.push(event);
        }
        Ok(())
    }

    /// `--remove-source-files`: tell the sender these entries (listing id, index) are in
    /// place, now or, under `--delay-updates`, once the delayed renames are done.
    fn confirm(&self, entries: &[(u32, u32)]) -> io::Result<()> {
        if self.features & feature::REMOVE_SOURCE == 0 || (self.opts.dry_run && self.moving.is_none()) || entries.is_empty() {
            return Ok(());
        }
        if self.opts.delay_updates || self.moving.is_some() {
            self.removals.lock().unwrap().extend_from_slice(entries);
            return Ok(());
        }
        send_removals(&self.tx, entries)
    }

    /// A hard-link member's event waits for its group; any other is reported now.
    fn emit_or_defer(&self, link_key: Option<&crate::protocol::HardlinkKey>, path: &[u8], event: OutputEvent) -> io::Result<()> {
        match link_key {
            Some(key) => self.hardlinks.lock().unwrap().defer_event(key, path, event),
            None => self.emit(event),
        }
    }

    fn queue_dir(&self, dir: ParsedDir) {
        let mut lanes = self.lanes.lock().unwrap();
        if !lanes.closed {
            lanes.dirs.push_back(dir);
        }
        drop(lanes);
        self.work.notify_one();
    }

    /// Queue a DATA frame's small files together, waking a worker for each directory among
    /// them rather than one for each file.
    fn queue_writes(&self, jobs: Vec<WholeJob>) {
        let mut wake = 0;
        {
            let mut lanes = self.lanes.lock().unwrap();
            if lanes.closed {
                return;
            }
            for job in jobs {
                if lanes.writes.back().is_none_or(|last| !last.same_dir(&job)) {
                    wake += 1;
                }
                lanes.write_bytes += job.charge();
                lanes.writes.push_back(job);
            }
        }
        for _ in 0..wake.min(WAKE_MOST) {
            self.work.notify_one();
        }
    }

    /// Wait on `settled`, counted so that workers know to wake this thread.
    fn wait_settled<'a>(&self, lanes: MutexGuard<'a, Lanes>) -> MutexGuard<'a, Lanes> {
        self.settle_waiters.fetch_add(1, Ordering::SeqCst);
        let lanes = self.settled.wait(lanes).unwrap();
        self.settle_waiters.fetch_sub(1, Ordering::SeqCst);
        lanes
    }

    /// After a change to `lanes`, made under its lock and released: a waiter counted itself
    /// under that lock before it waited, so it is either seen here or saw the change.
    fn wake_settled(&self) {
        if self.settle_waiters.load(Ordering::SeqCst) > 0 {
            self.settled.notify_all();
        }
    }

    /// A DIR goes to the workers once its parent's generator has run (`p->waiters`).
    fn dir_arrived(&self, dir: ParsedDir) {
        self.lanes.lock().unwrap().listed += dir.entries.len() + 1;
        if dir.parent_plus1 != 0 {
            let parent = dir.parent_plus1 - 1;
            let mut table = self.table.lock().unwrap();
            if !table.generated(parent) {
                table.waiting.entry(parent).or_default().push(dir);
                return;
            }
        }
        self.queue_dir(dir);
    }

    /// Wait until `done` holds for the queues, or a worker failed.
    fn wait_lanes(&self, done: impl Fn(&Lanes) -> bool) {
        let mut lanes = self.lanes.lock().unwrap();
        while !done(&lanes) && !lanes.closed {
            lanes = self.wait_settled(lanes);
        }
    }

    fn idle(lanes: &Lanes) -> bool {
        lanes.dirs.is_empty() && lanes.frames.is_empty() && lanes.writes.is_empty() && lanes.active == 0
    }

    /// A DATA frame goes to the workers whole, as `K_DATA` does: they decompress, check and
    /// apply it, so a small receiver's reader only reads.
    fn queue_frame(&self, lane: usize, payload: Vec<u8>) {
        let charge = data_charge(&payload).max(payload.capacity());
        let Some(credit) = self.data_budgets[lane].reserve(charge) else { return };
        let mut lanes = self.lanes.lock().unwrap();
        while !lanes.closed && lanes.write_bytes != 0 && charge > self.sizes.receive_queue.saturating_sub(lanes.write_bytes) {
            lanes = self.wait_settled(lanes);
        }
        if !lanes.closed {
            lanes.write_bytes += charge;
            lanes.frames.push_back(QueuedData { payload, credit });
        }
        drop(lanes);
        self.work.notify_one();
    }

    /// The connection is gone: write what had arrived, so that `--partial` keeps all of it.
    /// Listings are not compared any more, as there is no one to ask for files.
    fn finish_data(&self) {
        let mut lanes = self.lanes.lock().unwrap();
        lanes.dirs.clear();
        while !lanes.closed && !Self::idle(&lanes) {
            lanes = self.wait_settled(lanes);
        }
    }

    /// Stop the workers; queued work is dropped.
    fn close(&self) {
        for budget in &self.data_budgets {
            budget.close();
        }
        {
            let mut lanes = self.lanes.lock().unwrap();
            lanes.closed = true;
            lanes.dirs.clear();
            lanes.frames.clear();
            lanes.writes.clear();
            lanes.write_bytes = 0;
            lanes.listed = 0;
        }
        self.work.notify_all();
        self.settled.notify_all();
    }

    /// The first failure ends the transfer with a fatal message to the sender.
    fn fail(&self, error: &io::Error) {
        if stopped_writer(error) && !self.opts.am_server {
            // The sender stopped listening. Its reason, if it gave one, is still to be read.
            self.control.request_stop_after(super::LAST_WORD);
            return;
        }
        let text = error.to_string();
        let code = if text.starts_with("rejecting ") {
            4
        } else if text.starts_with(crate::transfer::REFUSE_UNRELATED) {
            delete::DELETE_LIMIT
        } else if text.starts_with(dir::CHANGE_DIR_FAILED) || text.starts_with(dir::NOT_A_DIRECTORY) {
            3
        } else if text.starts_with(WRITE_FAILED) {
            // rsync's "error in file IO"
            11
        } else {
            2
        };
        {
            let mut failed = self.failed.lock().unwrap();
            if failed.is_none() {
                *failed = Some(code);
                // XDO-02: a client that asked hears which file, with its errno, in a record;
                // the fatal message that ends the transfer then carries only the code.
                // A pulling client says it here, rather than have the sender echo it on its stderr.
                let text = match crate::errors::FileError::of(error) {
                    Some(file) if crate::errors::forward_record(code, &text, &self.detail(&file.path, file.errno)) => {
                        String::new()
                    }
                    Some(file) if !self.opts.am_server => {
                        crate::progress::eprint_detail(code, &format!("xs: {text}"), &self.detail(&file.path, file.errno));
                        String::new()
                    }
                    _ => said_here(self.opts, code, text),
                };
                let message = xs_wire::Message { kind: protocol::msg_kind::FATAL, code: code as u64, text };
                let _ = self.tx.send(frame_type::MSG, message.encode());
            }
        }
        self.close();
        self.control.request_stop();
    }

    /// A destination entry that could not be written or removed (`message` without `xs: `):
    /// said, naming it, and the transfer is partial.
    pub(super) fn file_failed(&self, path: &std::path::Path, error: Option<&io::Error>, message: &str) {
        crate::errors::receiver_failed(message, &self.detail(path, error.and_then(io::Error::raw_os_error)));
        self.partial_failure.store(true, Ordering::Relaxed);
    }

    /// `--immutable`: a file is not what its name says, and does not get it.
    pub(super) fn wrong_content(&self, path: &std::path::Path) {
        let text = format!("\"{}\" is not what its name says (its BLAKE3 differs), so it is left out", path.display());
        self.file_failed(path, None, &text);
    }

    /// `--dedup`: whether a file that is still to come can be made from an earlier one. While
    /// that one is not finished, the answer waits for it (`twin_done`).
    fn twin_asked(&self, payload: &[u8]) -> io::Result<()> {
        let Some(twins) = &self.twins else {
            return bad("protocol error: unnegotiated question for a file");
        };
        let mut d = Decoder::new(payload);
        let mut next = || {
            u32::try_from(d.var().map_err(decode_err)?)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad question for a file"))
        };
        let (file, from) = ((next()?, next()?), (next()?, next()?));
        if !d.is_empty() {
            return bad("protocol error: trailing question for a file");
        }
        let needed = {
            let table = self.table.lock().unwrap();
            let dir = table.dirs.get(file.0 as usize).and_then(Option::as_ref);
            dir.is_some_and(|dir| {
                dir.need.contains(&file.1) && dir.entries.get(file.1 as usize).is_some_and(|entry| entry.kind == protocol::T_REG)
            })
        };
        match twins.ask(file, from).filter(|_| needed) {
            Some(Some(there)) => self.twin_answer(file, there),
            Some(None) => {
                let mut data = self.data.lock().unwrap();
                let data = &mut *data;
                let mut table = self.table.lock().unwrap();
                let finished = data::settle_waited(self, &mut table.dirs, &mut data.infiles, &data.pool)?;
                self.created_files.fetch_add(finished, Ordering::Relaxed);
                crate::progress::stats().done_files.fetch_add(finished, Ordering::Relaxed);
                Ok(())
            }
            None => bad("protocol error: unexpected question for a file"),
        }
    }

    fn twin_answer(&self, file: twin::Id, there: bool) -> io::Result<()> {
        let mut e = Encoder::new();
        e.var(u64::from(file.0)).var(u64::from(file.1)).byte(u8::from(there));
        self.tx.send(frame_type::TWIN_REPLY, e.bytes)
    }

    /// A large file is at `path`, or failed: tell whoever waited for it.
    fn twin_done(&self, file: twin::Id, path: Option<&Path>) -> io::Result<()> {
        let Some(twins) = &self.twins else { return Ok(()) };
        let (waited, there) = twins.done(file, path);
        waited.into_iter().try_for_each(|file| self.twin_answer(file, there))
    }

    /// `path` may not be written: said, and the rest goes on.
    fn write_refused(&self, path: &std::path::Path, error: io::Error) {
        use crate::errors::FileError;
        let error = if FileError::of(&error).is_some() { error } else { super::file::write_error(path, error) };
        let errno = FileError::of(&error).and_then(|file| file.errno);
        crate::errors::receiver_failed(&error.to_string(), &self.detail(path, errno));
        self.partial_failure.store(true, Ordering::Relaxed);
    }

    /// What an `error` event says of `path` on this side: its name under the destination.
    fn detail(&self, path: &std::path::Path, errno: Option<i32>) -> crate::errors::Detail {
        let rel = path.strip_prefix(self.dest).unwrap_or(path);
        let rel = crate::errors::path_bytes(rel);
        crate::errors::Detail {
            side: crate::errors::Side::Receiver,
            path: Some(if rel.is_empty() { b".".to_vec() } else { rel.to_vec() }),
            errno,
        }
    }

    /// A line for the client to print: printed here when this side is the client, sent
    /// otherwise.
    fn notice(&self, text: String) {
        if !self.opts.am_server {
            crate::output::info(&text);
        } else {
            let message = xs_wire::Message { kind: protocol::msg_kind::OUT, code: 0, text };
            let _ = self.tx.send(frame_type::MSG, message.encode());
        }
    }

    /// A file of `size` bytes is to come where `before` is now: say so once the files so far
    /// need more than there is.
    fn takes_room(&self, size: i64, before: Option<&super::file::Stat>) {
        let Some(room) = &self.room else { return };
        // -b keeps the old one.
        let freed = before.filter(|before| before.is_file() && !self.opts.backup).map_or(0, |before| before.len() as i64);
        let needs = room.needs.fetch_add(size - freed, Ordering::Relaxed) + size - freed;
        if needs > 0 && needs as u64 > room.free && !room.said.swap(true, Ordering::Relaxed) {
            self.say_room(room);
        }
    }

    fn say_room(&self, room: &Room) {
        let space = crate::progress::Space { free: room.free, needs: room.needs.load(Ordering::Relaxed).max(0) as u64 };
        if self.opts.am_server {
            let message = xs_wire::Message { kind: protocol::msg_kind::SPACE, code: space.free, text: space.needs.to_string() };
            let _ = self.tx.send(frame_type::MSG, message.encode());
        } else {
            crate::progress::space(space);
        }
    }

    fn failure(&self) -> Option<i32> {
        *self.failed.lock().unwrap()
    }
}

/// The room on the destination's disk before anything was written, and how much more than it
/// holds now the files asked for so far will take.
struct Room {
    free: u64,
    needs: AtomicI64,
    said: AtomicBool,
}

impl Room {
    fn new(opts: &Options, dest: &std::path::Path) -> Option<Room> {
        let wanted = if opts.am_server { opts.extended & xs_wire::consts::extended::FREE_SPACE != 0 } else { opts.free_space };
        let free = crate::device::free_space(dest).filter(|_| wanted)?;
        Some(Room { free, needs: AtomicI64::new(0), said: AtomicBool::new(false) })
    }
}

/// Where one data stream's DATA frames come from: a pipe a transport handed over
/// (`DATA_STREAMS`), or a sealed TCP connection of `--direct`.
pub enum DataIn {
    /// Counted toward `Total bytes received`, as the control stream is.
    Pipe(crate::progress::Counted<fs::File>),
    Sealed(crate::progress::Counted<crate::direct::SealedReader>),
}

/// One extra data stream (`DATA_STREAMS`, `DIRECT_TCP`): its DATA frames join the workers' queue as the control
/// stream's do, with the same limit on what may wait. It ends at the stream's end, or when the
/// transfer stops for a failure (polled every 100 ms, as the control stream's reader is).
fn data_reader(r: &Receiving, lane: usize, input: DataIn, keepalive: bool) {
    use std::os::unix::io::AsRawFd;
    struct Stoppable<'a> {
        input: DataIn,
        control: &'a IoControl,
    }
    impl Read for Stoppable<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            loop {
                if self.control.stop_requested() {
                    return Err(io::Error::other("stopped after a failure"));
                }
                match &mut self.input {
                    DataIn::Pipe(file) => {
                        if ffi::readable_within(file.as_raw_fd(), 100)? {
                            return file.read(buffer);
                        }
                    }
                    // Its socket times out every 100 ms, mid-record or not, to come back here.
                    DataIn::Sealed(reader) => match reader.read(buffer) {
                        Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                        result => return result,
                    },
                }
            }
        }
    }
    if let DataIn::Pipe(file) = &input {
        ffi::widen_pipe(file.as_raw_fd());
    }
    let mut input = io::BufReader::with_capacity(256 << 10, Stoppable { input, control: &r.control });
    loop {
        let result = match protocol::read_checked(&mut input, keepalive, r.features) {
            Ok(None) => return,
            Ok(Some(mut frame)) if frame.kind == frame_type::DATA => {
                r.control.pace_read(frame.payload.len());
                r.queue_frame(lane, std::mem::take(&mut frame.payload));
                Ok(())
            }
            Ok(Some(frame)) => bad(format!("protocol error: frame {} on a data stream", frame.kind)),
            Err(_) if r.failure().is_some() || r.control.stop_requested() => return,
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            r.fail(&error);
            return;
        }
    }
}

/// The transfer ended with `error` once the sender had sent everything: the last write can still
/// fail, on a full disk say. The sender hears why, as it does of an earlier one, unless it is the
/// connection that failed.
fn stopped(r: &Receiving, error: io::Error) -> io::Result<(i32, bool)> {
    let of_a_file = crate::errors::FileError::of(&error).is_some();
    if !of_a_file && (stopped_writer(&error) || super::lost_connection(&error)) {
        return Err(error);
    }
    r.fail(&error);
    Ok((r.failure().unwrap_or(2), false))
}

/// A receiving worker: half of them prefer listings, the rest files (`scan_workers`).
fn receive_worker(r: &Receiving, prefers_dirs: bool, worker: usize) {
    let context = crate::context::current();
    let live = &context.live;
    loop {
        let job = {
            let mut lanes = r.lanes.lock().unwrap();
            loop {
                if live.holds_back(worker) && !lanes.closed {
                    drop(lanes);
                    live.is_at(worker, Doing::Held);
                    // This worker may have been woken for work it now leaves to the others.
                    r.work.notify_one();
                    std::thread::sleep(super::sender::HELD_BACK);
                    lanes = r.lanes.lock().unwrap();
                    continue;
                }
                let dirs_first = prefers_dirs && lanes.write_bytes < r.sizes.writes_first;
                // A frame of tiny files grows many times over when it is taken apart, so what
                // is waiting to be written goes first once that fills the queue.
                let full = lanes.write_bytes >= r.sizes.receive_queue && !lanes.writes.is_empty();
                let frame = |lanes: &mut Lanes| lanes.frames.pop_front().map(Job::Data);
                let job = if full {
                    take_writes(&mut lanes.writes).map(Job::Writes)
                } else if dirs_first {
                    lanes
                        .dirs
                        .pop_back()
                        .map(Job::Generate)
                        .or_else(|| frame(&mut lanes))
                        .or_else(|| take_writes(&mut lanes.writes).map(Job::Writes))
                } else {
                    frame(&mut lanes)
                        .or_else(|| take_writes(&mut lanes.writes).map(Job::Writes))
                        .or_else(|| lanes.dirs.pop_back().map(Job::Generate))
                };
                if let Some(job) = job {
                    lanes.active += 1;
                    break job;
                }
                if lanes.closed {
                    return;
                }
                live.is_at(worker, Doing::Waiting);
                lanes = r.work.wait(lanes).unwrap();
            }
        };
        live.is_at(worker, if matches!(job, Job::Generate(_)) { Doing::Listing } else { Doing::Writing });
        let mut listed = 0;
        let (result, charge) = match job {
            Job::Generate(dir) => {
                listed = dir.entries.len() + 1;
                (generate(r, dir), 0)
            }
            Job::Data(frame) => {
                let charge = frame.credit.bytes;
                (data_job(r, frame), charge)
            }
            Job::Writes(jobs) => {
                let charge = jobs.iter().map(WholeJob::charge).sum();
                let mut result = Ok(());
                for job in jobs {
                    result = write_job(r, job);
                    if result.is_err() {
                        break;
                    }
                }
                (result, charge)
            }
        };
        // Both before the job counts as done: the reader takes idle workers without a failure
        // for a transfer that is complete, and the end pass never runs beside this one.
        if let Err(error) = result {
            r.fail(&error);
        }
        settle_finals(r);
        {
            let mut lanes = r.lanes.lock().unwrap();
            lanes.active -= 1;
            lanes.write_bytes = lanes.write_bytes.saturating_sub(charge);
            lanes.listed = lanes.listed.saturating_sub(listed);
        }
        r.wake_settled();
    }
}

/// Receiver: send F_DEST; the reader decodes the sender's frames while `-j` workers compare
/// listings (answering each with a NEED) and write small files, as `Receiver::run` does;
/// then apply deferred directory metadata and send DONE.
#[allow(clippy::too_many_arguments)]
pub fn run_receiver<R: Read, W: Write + Send + 'static>(
    input: &mut R,
    output: W,
    opts: &Options,
    features: u64,
    dest: &[u8],
    control: Arc<IoControl>,
    local_output: Option<&mut Output>,
    data_in: Vec<DataIn>,
) -> io::Result<i32> {
    // DIRECT_RELAY: this server connected to the sender itself, in a copy between two hosts.
    let data_in =
        if features & (feature::DATA_STREAMS | feature::DIRECT_TCP | feature::DIRECT_RELAY) != 0 { data_in } else { Vec::new() };
    crate::sparse::set_enabled(opts.sparse);
    let sizes = Sizes::of(opts.memory);
    let mut output = FrameOut::new(output, None, control.clone());
    output.route_diagnostics();
    output.route_records(opts);
    let keepalive = features & feature::IO_CONTROL != 0;
    let dest_path = PathBuf::from(OsString::from_vec(dest.to_vec()));
    // -T and --link-dest's kind: a relative directory is the destination's, as rsync's.
    // A destination that is one file: its directory's.
    let one_file = dest_path.symlink_metadata().is_ok_and(|m| !m.is_dir());
    let base = if one_file { dest_path.parent().unwrap_or(Path::new(".")) } else { dest_path.as_path() };
    let fitted;
    let fits = if opts.am_server { opts.extended & xs_wire::consts::extended::FIT_DISK != 0 } else { opts.fit_disk };
    let given = opts;
    let opts = match crate::device::Plain::of(&dest_path).filter(|_| fits && !opts.list_only) {
        Some(plain) => {
            let window = if plain == crate::device::Plain::Fat { opts.modify_window.max(2) } else { opts.modify_window };
            fitted = Options { perms: false, modify_window: window, plain_disk: Some(plain), ..opts.clone() };
            &fitted
        }
        None => opts,
    };
    let resolved;
    let trash = opts.trash_request.clone().filter(|_| !opts.dry_run && !opts.list_only);
    let opts = if opts.temp_dir.is_some() || !opts.alt_dirs.is_empty() || opts.backup_dir.is_some() || trash.is_some() {
        let mut changed = opts.clone();
        if let Some(request) = trash {
            changed.trash = Some(Arc::new(Trash::new(base, request)));
            changed.backup = true;
        }
        if let Some(dir) = &opts.backup_dir {
            changed.backup_dir = Some(base.join(dir));
            changed.backup_base = base.to_path_buf();
        }
        if let Some(dir) = &opts.temp_dir {
            let full = base.join(dir);
            if !full.is_dir() {
                let text = format!("The temp-dir does not exist: {}", dir.display());
                // rsync's syntax error, 1.
                let text = said_here(opts, 1, text);
                let message = xs_wire::Message { kind: protocol::msg_kind::FATAL, code: 1, text };
                let _ = output.send(frame_type::MSG, &message.encode());
                return Ok(1);
            }
            changed.temp_dir = Some(full);
        }
        if !base.exists() && !dest.ends_with(b"/") && !opts.alt_dirs.is_empty() {
            let parent = base.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
            changed.beside = Some(Arc::new(protocol::Beside {
                renamed: AtomicBool::new(false),
                alt_dirs: opts.alt_dirs.iter().map(|dir| parent.join(dir)).filter(|dir| dir.is_dir()).collect(),
            }));
        }
        let beside = changed.beside.clone().unwrap_or_default();
        // One that does not exist is left out, with rsync's warning.
        changed.alt_dirs.retain_mut(|dir| {
            *dir = base.join(&*dir);
            // A destination still to be made (or in a dry run, not made) cannot be walked
            // through: `dst/../prev` is `prev`.
            if !base.exists() {
                *dir = without_parents(dir);
            }
            let found = dir.is_dir() || !beside.alt_dirs.is_empty();
            if !found {
                let name = crate::cli::ALT_DESTS[usize::from(opts.alt_dest.max(1) - 1)];
                crate::progress::eprint(&format!("--{name} arg does not exist: {}", dir.display()));
            }
            found
        });
        if changed.alt_dirs.is_empty() {
            changed.alt_dest = 0;
        }
        resolved = changed;
        &resolved
    } else {
        opts
    };
    // Before anything is written: this run changes the destination, so whatever was
    // recorded about it no longer holds (registry.rs). A journal run gets the mark to
    // compare, and an indexed one its index.
    let want_index =
        !opts.list_only && !opts.fake_super && ((opts.dest_index && !opts.am_server) || features & feature::DEST_INDEX != 0);
    let begin = crate::registry::begin(&dest_path, opts, want_index);
    if features & feature::JOURNAL != 0 {
        output.send(frame_type::JOURNAL, &begin.mark.clone().unwrap_or_default())?;
    }
    let journal_notes = begin.notes;
    let index = want_index.then(|| index::DestIndex::load(begin.index.as_deref()));
    if !opts.dest_told {
        let identity = crate::source_guard::destination_payload(&dest_path, opts.receiver_namespace.as_ref())?;
        output.send(frame_type::DEST, &identity)?;
    }
    // A removable destination gets what --fsync gives every disk, minus a sync per file:
    // ranges written out as they arrive, so progress follows the device, and one check of
    // the whole filesystem at the end, so a write error the kernel meets after `write`
    // returned (a stick that resets) fails the transfer instead of passing silently.
    let removable = !opts.fsync && !opts.dry_run && crate::device::is_removable(&dest_path);
    let filesystem = if removable { crate::device::Filesystem::open(&dest_path) } else { None };
    crate::errors::receiving(&dest_path, opts.plain_disk.is_some());
    let r = Receiving {
        opts,
        features,
        dest: &dest_path,
        tx: output.tx(),
        local: Mutex::new(local_output),
        table: Mutex::new(DirTable::default()),
        directory_budget: Arc::default(),
        finals: Arc::default(),
        hardlinks: Mutex::new(HardLinks::new(opts.hard_links && features & feature::HLINK != 0, &dest_path)),
        created_files: AtomicU64::new(0),
        created_dirs: AtomicU64::new(0),
        held: AtomicUsize::new(0),
        created_links: AtomicU64::new(0),
        deleted: AtomicU64::new(0),
        deletions: Mutex::new(Vec::new()),
        moved: OnceLock::new(),
        twins: (opts.extended & xs_wire::consts::extended::DEDUP != 0 && !opts.dry_run).then(twin::Placed::default),
        delete_count: AtomicU64::new(0),
        digests: !opts.dry_run
            && if opts.am_server {
                opts.extended & xs_wire::consts::extended::FILE_DIGESTS != 0
            } else {
                crate::progress::json()
            },
        delete_limited: AtomicBool::new(false),
        listed_entries: AtomicU64::new(0),
        source_has_files: AtomicBool::new(false),
        partial_failure: AtomicBool::new(false),
        room: Room::new(opts, &dest_path),
        unkept: AtomicU64::new(0),
        modes_asked: given.perms || given.owner || given.group,
        says_synced: fits,
        skipped: Mutex::new(Vec::new()),
        lanes: Mutex::new(Lanes::default()),
        data_budgets: (0..=data_in.len()).map(|_| ReceiveBudget::new(sizes.receive_queue)).collect(),
        sizes,
        work: Condvar::new(),
        settled: Condvar::new(),
        settle_waiters: AtomicUsize::new(0),
        failed: Mutex::new(None),
        rules: Mutex::default(),
        root_sent: AtomicBool::new(false),
        control,
        streams: Mutex::new(xattr::Incoming::new()),
        ids: Mutex::new(idmap::Receiver::default()),
        // Like the C++ receiver, one file's ranges stay serial unless an explicit
        // -jN (N > 1) asked for range concurrency; the default budget is for files.
        data: Mutex::new(DataState {
            infiles: HashMap::new(),
            pool: WritePool::new(
                if crate::parallel::explicit_ranges(opts.jobs) { crate::parallel::effective_jobs(opts.jobs) } else { 1 },
                opts.fsync || removable,
            ),
        }),
        progress_bytes: AtomicU64::new(0),
        journal: Mutex::new(None),
        index,
        filesystem,
        removals: Mutex::new(Vec::new()),
        moving: opts.verify.as_ref().map(|run| Moving::begin(run, base)),
    };
    for text in journal_notes {
        r.notice(format!("journal: {text}"));
    }
    let jobs = crate::parallel::effective_jobs(opts.jobs);
    crate::context::with(|context| context.live.set_workers(jobs));
    let received = std::thread::scope(|scope| {
        let r = &r;
        for worker in 0..jobs {
            // Half of them, at least one, prefer listings (`pool.scan_workers`).
            let prefers_dirs = worker < (jobs / 2).max(1);
            crate::context::spawn_scoped(scope, move || receive_worker(r, prefers_dirs, worker));
        }
        let readers: Vec<_> = data_in
            .into_iter()
            .enumerate()
            .map(|(index, file)| crate::context::spawn_scoped(scope, move || data_reader(r, index + 1, file, keepalive)))
            .collect();
        let received = receive(r, &mut output, input, keepalive, readers).or_else(|error| stopped(r, error));
        crate::context::with(|context| context.live.end());
        r.close();
        received
    });
    if !matches!(received, Ok((_, true))) {
        // The workers are joined now. One that was busy with a frame when the transfer
        // stopped may have opened a file after the reader's cleanup: settle and clean again.
        let mut data = r.data.lock().unwrap();
        let data = &mut *data;
        settle(&mut data.infiles, &data.pool);
        cleanup_partial(&mut data.infiles, opts, r.failure());
        super::file::discard_delayed();
    }
    if let Some(trash) = &opts.trash {
        trash.finish();
    }
    match received {
        Ok((code, true)) => {
            output.finish()?;
            if r.moving.is_some() {
                // The sender looks for the marks as it removes, and then closes its end.
                while let Ok(Some(frame)) = protocol::read_checked(input, keepalive, features) {
                    if frame.kind == frame_type::MSG {
                        // What it could not remove; its exit code says so too.
                        let _ = msg_code(&frame);
                    }
                }
            }
            Ok(code)
        }
        Ok((code, false)) => Ok(code),
        Err(error) => Err(error),
    }
}

/// `path` with each `..` taking off the name before it, as a path through a directory that
/// does not exist yet would resolve once it does.
fn without_parents(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir if matches!(clean.components().next_back(), Some(Component::Normal(_))) => {
                clean.pop();
            }
            Component::CurDir => {}
            other => clean.push(other),
        }
    }
    clean
}

/// The reader's side of a receive, and its end. Returns the exit code, and whether the
/// output should be finished cleanly.
fn receive<R: Read, W: Write + Send + 'static>(
    r: &Receiving,
    output: &mut FrameOut<W>,
    input: &mut R,
    keepalive: bool,
    readers: Vec<std::thread::ScopedJoinHandle<'_, ()>>,
) -> io::Result<(i32, bool)> {
    // Any way out but the clean one stops the data streams' readers too.
    let stop_readers = || r.control.request_stop();
    let (opts, features) = (r.opts, r.features);
    let mut staged = Vec::new();
    let mut listing_complete = false;
    let mut seen_dirs: Vec<bool> = Vec::new();
    let requests = file_requests(opts);
    // On every way out but the clean one, let large files' writes settle and keep or
    // remove what they left.
    let abandon = || {
        let mut data = r.data.lock().unwrap();
        let data = &mut *data;
        settle(&mut data.infiles, &data.pool);
        cleanup_partial(&mut data.infiles, opts, r.failure());
    };
    let mut sender_code: Option<i32> = None;
    let mut ended = false;
    let ack_enabled = opts.am_server && features & feature::PROGRESS_ACK != 0;
    let mut progress_last = (0u64, 0u64, Instant::now());
    while !ended {
        let mut frame = match protocol::read_checked(input, keepalive, features) {
            Ok(Some(frame)) => frame,
            Ok(None) => {
                // Read first: what fails from here on is not why the transfer stopped.
                let failure = r.failure();
                if failure.is_none() {
                    r.finish_data();
                }
                r.close();
                stop_readers();
                abandon();
                // A pulling client says why it stopped; a server has no one to tell.
                let code = failure.unwrap_or_else(|| {
                    if opts.am_server {
                        super::CONNECTION_CLOSED
                    } else {
                        super::connection_closed("receiver")
                    }
                });
                return Ok((code, false));
            }
            Err(error) => {
                // A worker's failure has been sent already; this read only stopped for it.
                let failure = r.failure();
                // Without a failure here, only a sender that stopped listening ends the reading.
                let lost = super::lost_connection(&error) || !opts.am_server && r.control.stop_requested();
                if failure.is_none() && lost {
                    r.finish_data();
                }
                let code = failure.unwrap_or_else(|| {
                    if !opts.am_server && lost {
                        return super::connection_closed("receiver");
                    }
                    let _ = send_fatal(output, &said_here(opts, 2, error.to_string()));
                    2
                });
                r.close();
                stop_readers();
                abandon();
                return Ok((code, false));
            }
        };
        let result = match frame.kind {
            frame_type::DIR => {
                let parsed = {
                    let mut streams = r.streams.lock().unwrap();
                    let ids = r.ids.lock().unwrap();
                    parse_dir(opts, features, &frame, &mut streams, &ids, &mut seen_dirs, &r.directory_budget, requests.as_ref())
                };
                parsed.and_then(|dir| {
                    if opts.prune_empty {
                        if listing_complete {
                            return bad("protocol error: DIR after LIST_END");
                        }
                        staged.push(dir);
                        return Ok(());
                    }
                    r.dir_arrived(dir);
                    // Every listing counted can be compared without reading on: a DIR never
                    // comes before its parent's, and a worker's NEED never waits to be sent.
                    // `held` only rises in a worker's job, which notifies `settled` after.
                    r.wait_lanes(|lanes| lanes.listed <= r.sizes.listed || r.held.load(Ordering::Relaxed) > 0);
                    Ok(())
                })
            }
            frame_type::DATA => {
                r.queue_frame(0, std::mem::take(&mut frame.payload));
                Ok(())
            }
            frame_type::DELTA_REQUEST => {
                let mut table = r.table.lock().unwrap();
                process_delta_request(&r.tx, &frame.payload, opts, features, &mut table.dirs)
            }
            frame_type::TWIN_REQUEST => r.twin_asked(&frame.payload),
            frame_type::XATTR_START | frame_type::XATTR_CHUNK | frame_type::XATTR_END => {
                if features & feature::XATTR_STREAM == 0 {
                    bad("protocol error: unnegotiated xattr value stream")
                } else {
                    r.streams.lock().unwrap().receive(frame.kind, &frame.payload, features)
                }
            }
            frame_type::LIST_END => {
                if !opts.prune_empty {
                    crate::progress::stats().scan_done.store(true, Ordering::Relaxed);
                    Ok(())
                } else if listing_complete || !frame.payload.is_empty() {
                    bad("protocol error: bad LIST_END")
                } else {
                    listing_complete = true;
                    dir::prune_dirs(r, &mut staged).map(|()| {
                        for dir in staged.drain(..) {
                            r.dir_arrived(dir);
                        }
                        crate::progress::stats().scan_done.store(true, Ordering::Relaxed);
                    })
                }
            }
            frame_type::DATA_END if opts.prune_empty && !listing_complete => bad("protocol error: DATA_END before LIST_END"),
            frame_type::DATA_END => {
                let mut d = Decoder::new(&frame.payload);
                match d.var().map_err(decode_err) {
                    Ok(code) => {
                        sender_code = Some(i32::try_from(code).unwrap_or(23));
                        ended = true;
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            frame_type::IDMAP => {
                if features & feature::IDMAP == 0 {
                    bad("ID map without negotiated name-mapping support")
                } else {
                    if opts.maps_names() {
                        r.ids.lock().unwrap().learn(&frame.payload);
                    }
                    Ok(())
                }
            }
            frame_type::JOURNAL_BEGIN => {
                if features & feature::JOURNAL == 0 || opts.dry_run || frame.payload.len() > crate::journal::MARK_MAX {
                    bad("protocol error: unexpected journal mark")
                } else {
                    *r.journal.lock().unwrap() = Some(std::mem::take(&mut frame.payload));
                    Ok(())
                }
            }
            frame_type::CHOWN_CONFIG => bad("protocol error: unnegotiated ownership configuration"),
            frame_type::MSG => match msg_code(&frame) {
                Ok(Some(code)) => {
                    stop_readers();
                    return Ok((code, false));
                }
                Ok(None) => Ok(()),
                Err(error) => Err(error),
            },
            other => bad(format!("protocol error: unexpected frame {other} from sender")),
        };
        let result = result.and_then(|()| {
            if frame.kind == frame_type::DATA {
                let (bytes, files) = (r.progress_bytes.load(Ordering::Relaxed), r.created_files.load(Ordering::Relaxed));
                progress_ack(output, features, bytes, files, false, &mut progress_last)?;
            }
            Ok(())
        });
        if let Err(error) = result {
            r.fail(&error);
        }
        if let Some(code) = r.failure() {
            r.close();
            stop_readers();
            abandon();
            return Ok((code, false));
        }
    }
    // DATA_END comes after the sender closed its data streams, but they may still be arriving:
    // every stream must end before the workers can be idle for good.
    for reader in readers {
        let _ = reader.join();
    }
    // Every listing has been compared and every frame applied once the workers are idle.
    r.wait_lanes(Receiving::idle);
    if let Some(code) = r.failure() {
        abandon();
        return Ok((code, false));
    }
    let mut data = r.data.lock().unwrap();
    let DataState { infiles, pool } = &mut *data;
    if !r.streams.lock().unwrap().drained() {
        let _ = send_fatal(output, &said_here(opts, 2, "protocol error: unreferenced xattr value stream".into()));
        cleanup_partial(infiles, opts, r.failure());
        return Ok((2, true));
    }
    let mut table = r.table.lock().unwrap();
    let table = &mut *table;
    // DATA_END may follow the last END while that file's range writes are still
    // in the pool; drain every completion before publishing or cleaning up.
    while infiles.values().any(|infile| infile.pending > 0) {
        let Some(done) = pool.recv_done() else {
            break;
        };
        if let Some(key) = apply_write(Some(r), done, infiles)? {
            let finished = finish_ready(r, &mut table.dirs, infiles, key)?;
            r.created_files.fetch_add(finished, Ordering::Relaxed);
            crate::progress::stats().done_files.fetch_add(finished, Ordering::Relaxed);
        }
    }
    let finished = drain_writes(r, &mut table.dirs, infiles, pool)?;
    r.created_files.fetch_add(finished, Ordering::Relaxed);
    crate::progress::stats().done_files.fetch_add(finished, Ordering::Relaxed);
    let missing = !table.waiting.is_empty() || table.dirs.iter().flatten().any(|dir| !dir.need.is_empty());
    if !infiles.is_empty() || missing {
        let _ = send_fatal(output, &said_here(opts, 2, "protocol error: incomplete file data".into()));
        cleanup_partial(infiles, opts, r.failure());
        return Ok((2, true));
    }
    cleanup_partial(infiles, opts, r.failure());
    // --delay-updates: every finished file goes in place now, before hard links are made
    // from them and directories get their times.
    let mut renamed_all = true;
    for (path, error) in super::file::publish_delayed(opts) {
        r.file_failed(&path, Some(&error), &format!("rename \"{}\" failed: {}", path.display(), crate::errors::describe(&error)));
        renamed_all = false;
    }
    let mut skipped = std::mem::take(&mut *r.skipped.lock().unwrap());
    skipped.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
    for (name, _charge) in skipped {
        r.notice(format!(
            "skipping non-regular file \"{}\"",
            String::from_utf8_lossy(&crate::output::escape_name(&name, opts.raw_names))
        ));
    }
    if let Some(plain) = opts.plain_disk {
        let mut lost = Vec::new();
        if r.modes_asked {
            lost.push("owners and permissions".to_string());
        }
        match r.unkept.load(Ordering::Relaxed) {
            0 => {}
            1 => lost.push("1 link or special file".into()),
            count => lost.push(format!("{} links and special files", crate::output::fmt_num(count))),
        }
        if !lost.is_empty() {
            r.notice(format!("left out {}, which {} cannot keep", lost.join(" and "), plain.name()));
        }
    }
    let mut created_files = r.created_files.load(Ordering::Relaxed);
    let mut hardlinks = r.hardlinks.lock().unwrap();
    if hardlinks.enabled {
        let mut local = r.local.lock().unwrap().take();
        let shown = local.as_deref_mut();
        finalize_hardlinks(&mut hardlinks, output, features, opts, &mut created_files, shown, &|path, error| {
            r.write_refused(path, error)
        })?;
        // For what --delete still has to say.
        *r.local.lock().unwrap() = local;
        let linked = std::mem::take(&mut hardlinks.linked);
        r.confirm(&linked)?;
    }
    // --delay-updates: confirmed only if every file went in place; which one did not is
    // not known here.
    let held = std::mem::take(&mut *r.removals.lock().unwrap());
    let durable = r.moving.as_ref().is_none_or(|moving| moving.checked(r, &held));
    if renamed_all && durable && !held.is_empty() {
        send_removals(&r.tx, &held)?;
    }
    if opts.del {
        delete::run(r, sender_code.is_some_and(|code| code != 0));
    }
    // What has not finished yet, deepest first, so setting a directory's times comes after
    // every change inside it.
    let mut finals = remaining_finals(r);
    finals.sort_by_key(|(final_dir, _)| std::cmp::Reverse(final_dir.path.components().count()));
    for (final_dir, _charge) in finals {
        apply_final(opts, &final_dir);
    }
    crate::transfer::file::finish_backup_dirs(opts);
    crate::transfer::file::finish_flags(opts);
    let mut write_failed = false;
    if let Some(filesystem) = &r.filesystem {
        if let Err(error) = filesystem.check() {
            crate::progress::eprint(&format!(
                "xs: writing to the removable disk under \"{}\" failed after the data was handed over: {} (some files may be incomplete; check the disk, then rerun with -c)",
                r.dest.display(),
                crate::errors::describe(&error)
            ));
            write_failed = true;
        }
    }
    if let Some(room) = r.room.as_ref().filter(|_| opts.dry_run) {
        r.say_room(room);
    }
    if ack_enabled {
        let bytes = r.progress_bytes.load(Ordering::Relaxed);
        progress_ack(output, features, bytes, created_files, true, &mut progress_last)?;
    }
    if !opts.am_server {
        super::record_totals(r.progress_bytes.load(Ordering::Relaxed), created_files);
        super::record_deleted(r.deleted.load(Ordering::Relaxed));
        crate::progress::created(
            created_files,
            r.created_dirs.load(Ordering::Relaxed),
            r.created_links.load(Ordering::Relaxed),
            0,
        );
    }
    let sender_code = sender_code.unwrap_or(0);
    let partial_failure = r.partial_failure.load(Ordering::Relaxed) || crate::errors::attributes_failed();
    let code = if sender_code != 0 {
        sender_code
    } else if write_failed {
        // rsync's RERR_FILEIO.
        11
    } else if partial_failure {
        // Before the limit, as rsync's.
        23
    } else if r.delete_limited.load(Ordering::Relaxed) {
        delete::DELETE_LIMIT
    } else {
        0
    };
    if code == 0 && r.filesystem.is_some() && r.says_synced {
        // The client says it, after everything else.
        if opts.am_server {
            let message = xs_wire::Message { kind: protocol::msg_kind::SYNCED, code: 0, text: String::new() };
            output.send(frame_type::MSG, &message.encode())?;
        } else {
            crate::context::with(|context| context.synced.store(true, Ordering::Relaxed));
        }
    }
    // Last of all, once everything this run changes is in place: only a clean run's
    // destination matches the snapshot its sender took.
    if let Some(mark) = r.journal.lock().unwrap().take().filter(|_| code == 0) {
        if let Err(text) = crate::registry::store_mark(r.dest, &mark) {
            r.notice(format!("journal: {text}"));
        }
    }
    if let (Some(index), 0, false) = (&r.index, code, opts.dry_run) {
        let body = index.finish();
        let stored = fs::canonicalize(r.dest)
            .map_err(|error| crate::errors::describe(&error))
            .and_then(|dest| crate::registry::store_index(&dest, &body));
        if let Err(text) = stored {
            r.notice(format!("dest-index: {text}"));
        }
    }
    if opts.am_server && features & feature::TOTALS != 0 {
        // A client between two hosts (F11) sees neither end's files: these are its --stats.
        output.send(frame_type::TOTALS, &crate::progress::encoded_totals())?;
    }
    // Before the other end hears that the run is over, and may start another.
    if let Some(trash) = &opts.trash {
        trash.finish();
    }
    let mut done = Encoder::new();
    done.var(code as u64);
    done.var(created_files)
        .var(r.created_dirs.load(Ordering::Relaxed))
        .var(r.created_links.load(Ordering::Relaxed))
        .var(0)
        .var(r.deleted.load(Ordering::Relaxed));
    output.send(frame_type::DONE, &done.bytes)?;
    Ok((code, true))
}

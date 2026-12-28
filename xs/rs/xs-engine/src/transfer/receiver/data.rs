//! DATA records on a worker: decompress and verify a frame, decode its records,
//! assemble large files from chunks, and publish each file once its writes settle.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::{fs::FileExt, io::AsRawFd};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use xs_wire::algorithms::{ChecksumSuite, FileDigest};
use xs_wire::resume::ResumePrefix;
use xs_wire::{Decoder, Encoder};

use crate::acls;
use crate::delta;
use crate::ffi;
use crate::idmap;
use crate::protocol::{self, bad, decode_err, feature, frame_type, rec, EntryMeta, Options, T_REG};
use crate::resume;
use crate::scan;
use crate::xattr;

use crate::parallel::{WriteDone, WritePool};

use crate::transfer::event::{taken_event, transferred_code};
use crate::transfer::file::{
    add_range, adopt_partial, covered_from, create_direct, create_temp, direct_create, drop_partial, file_mode, finish_infile,
    is_device, partial_path, refused, reserve_chunk, write_error, write_whole, DestDir, InFile, Stat, TempGuard,
};
use crate::transfer::hardlink::HardLinks;
use crate::transfer::local;
use crate::transfer::outbox::FrameTx;
use crate::transfer::restart::{note_path, Notes};

use super::dir::{release_finished, RecvDir};
use super::{Contents, QueuedData, ReceivedData, Receiving, WholeJob};

pub(super) struct DataState {
    pub(super) infiles: HashMap<(u32, u32, u32), InFile>,
    pub(super) pool: WritePool,
}

/// What a queued DATA frame is charged: a compressed frame its raw size, as the reader's
/// bound counts work, not bytes on the wire.
pub(super) fn data_charge(payload: &[u8]) -> usize {
    if payload.len() > 9 && payload[0] & 1 != 0 {
        if let Ok(size) = Decoder::new(&payload[9..]).var() {
            return size.min(protocol::MAX_DATA_BODY as u64) as usize + 9;
        }
    }
    payload.len()
}

/// One DATA frame on a worker: decompress and check it with no lock held, then apply its
/// records in order.
pub(super) fn data_job(r: &Receiving, frame: QueuedData) -> io::Result<()> {
    let (records, base) = decode_data(frame.payload, r.features)?;
    let records = Arc::new(ReceivedData { records, _credit: frame.credit });
    let mut data = r.data.lock().unwrap();
    let data = &mut *data;
    let mut table = r.table.lock().unwrap();
    let table = &mut *table;
    let mut writes = Vec::new();
    let bytes = {
        let mut streams = r.streams.lock().unwrap();
        let ids = r.ids.lock().unwrap();
        process_data(
            &records,
            base,
            r.opts,
            r.features,
            &mut streams,
            &ids,
            &mut table.dirs,
            &mut data.infiles,
            &mut data.pool,
            &mut writes,
            r,
        )?
    };
    r.queue_writes(writes);
    r.progress_bytes.fetch_add(bytes, Ordering::Relaxed);
    crate::progress::stats().done_bytes.fetch_add(bytes, Ordering::Relaxed);
    let finished = drain_writes(r, &mut table.dirs, &mut data.infiles, &data.pool)?
        + settle_waited(r, &mut table.dirs, &mut data.infiles, &data.pool)?;
    r.created_files.fetch_add(finished, Ordering::Relaxed);
    crate::progress::stats().done_files.fetch_add(finished, Ordering::Relaxed);
    Ok(())
}

/// A DATA frame's records, decompressed if they were and checked against their XXH3-64,
/// and where in the buffer they start. Uncompressed records stay where they arrived.
pub(in crate::transfer) fn decode_data(payload: Vec<u8>, features: u64) -> io::Result<(Vec<u8>, usize)> {
    if payload.len() < 9 {
        return bad("protocol error: short DATA frame");
    }
    let compressed = payload[0] & 1 != 0;
    let want = u64::from_le_bytes(payload[1..9].try_into().unwrap());
    let (records, base) = if compressed {
        // OPT-C4: into a kept buffer, and the compressed one is kept for the next read.
        let mut records = crate::buffers::take(data_charge(&payload));
        protocol::unpack_into(&payload[9..], features, protocol::MAX_DATA_BODY, &mut records)?;
        crate::buffers::give(payload);
        (records, 0)
    } else {
        if payload.len() - 9 > protocol::MAX_DATA_BODY {
            return bad("protocol error: oversized DATA frame body");
        }
        (payload, 9)
    };
    if ffi::checksum64(ChecksumSuite::from_features(features).frame, &records[base..], 0) != want {
        return bad("data corruption detected in transfer stream");
    }
    Ok((records, base))
}

/// `error`, saying which file it was about.
fn named(path: &std::path::Path, error: io::Error) -> io::Error {
    if error.raw_os_error().is_some() {
        write_error(path, error)
    } else {
        error
    }
}

/// Write one small file and report it.
pub(super) fn write_job(r: &Receiving, job: WholeJob) -> io::Result<()> {
    let mut event = job.event;
    match &job.contents {
        Contents::Records(records, bytes) => {
            if r.opts.immutable && !crate::immutable::fits(&job.name, &records[bytes.clone()]) {
                r.wrong_content(&job.final_path);
                return Ok(());
            }
            match write_whole(
                &job.dir,
                &job.name,
                &job.final_path,
                &job.attrs,
                &records[bytes.clone()],
                r.opts,
                job.before.as_ref(),
            ) {
                Err(error) if refused(&error) => {
                    r.write_refused(&job.final_path, error);
                    return Ok(());
                }
                written => written.map_err(|error| named(&job.final_path, error))?,
            }
        }
        Contents::Local(source, total) | Contents::Twin((source, _), total) => {
            let known = match &job.contents {
                Contents::Twin((_, identity), _) => Some(*identity),
                _ => None,
            };
            let copied = local::copy(source, known, *total, &job.final_path, &job.attrs, r.opts, |bytes| {
                r.progress_bytes.fetch_add(bytes, Ordering::Relaxed);
                crate::progress::stats().done_bytes.fetch_add(bytes, Ordering::Relaxed);
                !r.lanes.lock().unwrap().closed
            });
            match copied {
                Ok(file) if r.digests => event.digest = delta::file_digest(&file, *total as i64).ok().flatten(),
                Ok(_) => {}
                Err(local::Failed::Write(error)) if refused(&error) => {
                    r.write_refused(&job.final_path, error);
                    return r.twin_done(job.removal, None);
                }
                Err(local::Failed::Write(error)) => return Err(error),
                Err(local::Failed::Source(error)) => {
                    let text = format!("read errors mapping \"{}\": {}", source.display(), crate::errors::describe(&error));
                    r.file_failed(&job.final_path, Some(&error), &text);
                    return r.twin_done(job.removal, None);
                }
            }
            r.twin_done(job.removal, Some(&job.final_path))?;
        }
    }
    if r.opts.partial_dir.is_some() {
        // What an earlier run kept of it is no use any more.
        drop_partial(r.opts, &job.final_path);
    }
    r.confirm(&[job.removal])?;
    r.created_files.fetch_add(1, Ordering::Relaxed);
    crate::progress::stats().done_files.fetch_add(1, Ordering::Relaxed);
    crate::progress::small_file_done();
    r.emit_or_defer(job.link_key.as_ref(), &job.event_path, event)
}

pub(super) fn data_prefix(d: &mut Decoder<'_>) -> io::Result<ResumePrefix> {
    let size = i64::try_from(d.var().map_err(decode_err)?)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad resume prefix"))?;
    Ok(ResumePrefix { size, ..ResumePrefix::default() })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn open_infile(
    dir: &RecvDir,
    entry: &EntryMeta,
    total: i64,
    before: Option<Stat>,
    link_key: Option<crate::protocol::HardlinkKey>,
    prefix: ResumePrefix,
    resume_digest: FileDigest,
    delta: bool,
    moved: Option<&delta::DeltaBasis>,
    attempt: u32,
    r: &Receiving,
) -> io::Result<InFile> {
    let opts = r.opts;
    // By default, not a file whose older version is here: its next copy sends only what differs.
    let keeps = opts.keeps(total) && !(delta && opts.keeps_large());
    let name = dir.rename_to.clone().unwrap_or_else(|| entry.name.clone());
    let final_path = dir.dest.join(OsStr::from_bytes(&name));
    let mut device = opts.write_devices && is_device(&final_path);
    let existing = before.as_ref().filter(|before| opts.inplace && before.is_file());
    let mut inplace = !device && existing.is_some();
    let mut direct = false;
    // --partial-dir: what an earlier run kept there is the prefix NEED offered.
    let kept_at = partial_path(opts, &final_path).filter(|_| opts.keeps(total));
    let earlier = kept_at.as_deref().filter(|path| !inplace && !device && path.is_file());
    if opts.keeps_large() && prefix.is_empty() && earlier.is_some() {
        // It starts none of what is sent now, and may be large.
        drop_partial(opts, &final_path);
    }
    let temp_dir = opts.temp_dir.as_deref().unwrap_or(&dir.dest);
    let adopted = earlier.filter(|_| !prefix.is_empty()).and_then(|earlier| adopt_partial(earlier, temp_dir, &name, opts));
    let in_place = adopted.is_some();
    let opened = if let Some(adopted) = adopted {
        Ok(adopted)
    } else if device {
        crate::disk_image::open_sync_device(&final_path, total.max(0) as u64).map(|file| (final_path.clone(), file))
    } else if let Some(before) = existing {
        let fallback;
        let out = if let Some(out) = dir.out.as_deref() {
            out
        } else {
            fallback = DestDir::by_path(&dir.dest);
            &fallback
        };
        crate::transfer::file::backup(opts, &final_path, true)
            .and_then(|_| out.open_inplace(&name, &final_path, before, delta))
            .map(|file| (final_path.clone(), file))
    } else {
        // --no-atomic, where an interrupted file is sent again by its time (`direct_create`).
        let new = opts.direct_new && before.is_none() && attempt == 0 && opts.temp_dir.is_none() && !keeps && direct_create(opts);
        if new {
            crate::transfer::file::note_added(opts, &final_path, false)?;
        }
        match new.then(|| create_direct(&final_path)).transpose().map(Option::flatten) {
            Ok(Some(file)) => {
                direct = true;
                Ok((final_path.clone(), file))
            }
            Ok(None) => create_temp(temp_dir, &name),
            Err(error) => Err(error),
        }
    };
    let (temp, mut file, denied) = match opened {
        Ok((temp, file)) => (temp, file, false),
        // Only this file is lost: what comes for it is read and dropped, as when the prefix of
        // a file written in place has changed.
        Err(error) if refused(&error) => {
            r.write_refused(&final_path, error);
            (device, inplace) = (false, true);
            (final_path.clone(), std::fs::File::options().write(true).open("/dev/null")?, true)
        }
        Err(error) => return Err(named(&final_path, error)),
    };
    // A moved file shares its old one's storage where the filesystem can do that. The finished
    // file is compared with the sender's as a whole all the same.
    let whole = |basis: &&delta::DeltaBasis| basis.signature.size == total && !opts.sparse && !opts.preallocate && !opts.no_clone;
    let mut cloned = false;
    if let Some(basis) = moved.filter(whole).filter(|_| !(device || inplace || direct || in_place) && prefix.is_empty()) {
        let metadata = basis.file.metadata()?;
        if let Some(clone) = local::clone(&basis.file, &metadata, &temp, &file).map_err(|error| named(&final_path, error))? {
            file = clone;
            cloned = true;
        }
    }
    let basis = if in_place { &temp } else { earlier.unwrap_or(&final_path) };
    let prefix_ok = !denied
        && (prefix.is_empty()
            || (!device && resume::restore_prefix(&file, basis, &prefix, resume_digest, inplace || in_place).is_ok()));
    if opts.preallocate && !device && prefix_ok {
        crate::sparse::preallocate(&file, u64::try_from(total).unwrap_or(0));
    }
    let temporary = !device && !inplace;
    let kept = (keeps && prefix_ok && temporary).then(|| Arc::new(AtomicI64::new(prefix.size.max(0))));
    let note = kept.is_some().then(|| note_path(&dir.dest, &temp));
    let mut notes = note.clone().map_or_else(Notes::off, |note| Notes::new(note, prefix.size));
    if in_place && prefix_ok {
        notes.adopted(prefix.size, &temp, &file, &final_path);
    }
    if prefix_ok && !prefix.is_empty() {
        opts.resumed(&scan::join_rel(&dir.rel, &entry.name), prefix.size);
    }
    let guard = temporary.then(|| TempGuard::kept(&temp, kept_at.as_deref().unwrap_or(&final_path), kept.clone(), note));
    Ok(InFile {
        temp,
        _guard: guard,
        device,
        inplace,
        direct,
        kept,
        least_kept: opts.least_kept(),
        notes,
        file,
        final_path,
        ranges: Vec::new(),
        total: Some(total),
        attrs: None,
        status: None,
        finished: false,
        pending: 0,
        entry: entry.clone(),
        before,
        event_path: scan::join_rel(&dir.rel, &entry.name),
        link_key,
        prefix: prefix.size,
        prefix_ok,
        chunks: Default::default(),
        delta,
        cloned,
        delta_sum: Default::default(),
        ok: true,
        slot: crate::progress::FileSlot::claim(&scan::join_rel(&dir.rel, &entry.name), total),
    })
}

fn write_out(infile: &InFile, bytes: &[u8], offset: u64) -> io::Result<()> {
    let _writing = crate::transfer::Writing::start();
    infile.layout().write(infile.file.as_raw_fd(), bytes, offset, |run, at| infile.file.write_all_at(run, at))
}

/// `Receiver::on_delta_request`: only a requested regular file gets a basis, and
/// one request per file is allowed. The reply carries the signature or a zero
/// presence byte, compressed exactly as the C++ sender reads it.
pub(super) fn process_delta_request(
    tx: &FrameTx,
    payload: &[u8],
    opts: &Options,
    features: u64,
    dirs: &mut [Option<Box<RecvDir>>],
) -> io::Result<()> {
    if features & feature::DELTA == 0 {
        return bad("protocol error: unnegotiated delta request");
    }
    let mut d = Decoder::new(payload);
    let id = u32::try_from(d.var().map_err(decode_err)?)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad delta request"))?;
    let idx = u32::try_from(d.var().map_err(decode_err)?)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad delta request"))?;
    if !d.is_empty() {
        return bad("protocol error: trailing delta request");
    }
    let dir = dirs
        .get_mut(id as usize)
        .and_then(Option::as_mut)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "protocol error: premature delta request"))?;
    let entry = dir
        .entries
        .get(idx as usize)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "protocol error: unrequested delta basis"))?;
    if entry.kind != T_REG || !dir.need.contains(&idx) || !dir.delta_candidates.contains(&idx) {
        return bad("protocol error: unrequested delta basis");
    }
    if !dir.delta_requested.insert(idx) {
        return bad("protocol error: duplicate delta request");
    }
    let name = dir.rename_to.clone().unwrap_or_else(|| entry.name.clone());
    let path = match dir.alternates.get(&idx).filter(|_| dir.lacks(idx)) {
        Some((path, _)) => path.clone(),
        None => dir.dest.join(dir.similar.get(&idx).map_or(OsStr::from_bytes(&name), |similar| similar.as_os_str())),
    };
    let checksums = ChecksumSuite::from_features(features).delta;
    let basis =
        delta::destination_basis(&path, checksums, opts.delta_seed, opts.inplace, opts.block_size).ok().flatten().map(Arc::new);
    let signature = basis.as_ref().map(|basis| basis.signature.clone());
    let reply = delta::signature_reply(id, idx, signature.as_ref(), opts.compress, opts.compress_level);
    if let Some(basis) = basis {
        dir.bases.insert(idx, basis);
    }
    tx.send(frame_type::DELTA_SIGNATURE, reply)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn process_data(
    records: &Arc<ReceivedData>,
    base: usize,
    opts: &Options,
    features: u64,
    streams: &mut xattr::Incoming,
    ids: &idmap::Receiver,
    dirs: &mut [Option<Box<RecvDir>>],
    infiles: &mut HashMap<(u32, u32, u32), InFile>,
    pool: &mut WritePool,
    writes: &mut Vec<WholeJob>,
    r: &Receiving,
) -> io::Result<u64> {
    let mut added_bytes = 0u64;
    let raw = &records[base..];
    let resume_enabled = opts.resumes() && features & feature::RESUME != 0;
    let resume_digest = ChecksumSuite::from_features(features).resume_prefix;
    let mut d = Decoder::new(raw);
    while !d.is_empty() {
        let id =
            u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad DATA id"))?;
        let idx = u32::try_from(d.var().map_err(decode_err)?)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad DATA index"))?;
        let kind = d.byte().map_err(decode_err)?;
        let dir = dirs
            .get_mut(id as usize)
            .and_then(|d| d.as_mut())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad DATA record"))?;
        let entry = dir
            .entries
            .get(idx as usize)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad DATA record"))?;
        if entry.kind != T_REG || !dir.need.contains(&idx) {
            return bad("protocol error: unrequested file data");
        }
        let before = dir.existing.get(idx as usize).and_then(Clone::clone);
        let event_path = scan::join_rel(&dir.rel, &entry.name);
        let event_source = entry.output_source.clone();
        let link_key = HardLinks::key(&entry, features);
        let delta = matches!(kind, rec::LITERAL | rec::COPY | rec::DELTA_END);
        let basis = if delta {
            if features & feature::DELTA == 0 {
                return bad("protocol error: unnegotiated delta data");
            }
            match dir.bases.get(&idx) {
                Some(basis) => Some(basis.clone()),
                None => return bad("protocol error: unrequested delta data"),
            }
        } else {
            None
        };
        // Another file that this one likely is, under a new name.
        let moved = basis.as_deref().filter(|_| dir.similar.contains_key(&idx));
        match kind {
            rec::WHOLE | rec::LOCAL | rec::TWIN => {
                // Only a local copy's own peer agreed to read a path the sender names.
                let source = if kind == rec::LOCAL {
                    if opts.extended & xs_wire::consts::extended::LOCAL_COPY == 0 {
                        return bad("protocol error: unnegotiated local source");
                    }
                    let total = d.var().map_err(decode_err)?;
                    let path = std::path::PathBuf::from(OsStr::from_bytes(d.str().map_err(decode_err)?));
                    if !path.is_absolute() || i64::try_from(total).is_err() {
                        return bad("protocol error: bad local source");
                    }
                    Some(Contents::Local(path, total))
                } else if kind == rec::TWIN {
                    let total = d.var().map_err(decode_err)?;
                    let from = r.twins.as_ref().and_then(|twins| twins.source((id, idx), total));
                    let Some(from) = from else {
                        return bad("protocol error: a copy of a file that was not agreed");
                    };
                    crate::progress::stats().matched_bytes.fetch_add(total, Ordering::Relaxed);
                    Some(Contents::Twin(from, total))
                } else {
                    None
                };
                let mut attrs = protocol::get_file_attrs(&mut d, features)?;
                if features & feature::XATTRS != 0 {
                    attrs.xattrs = xattr::get_xattrs(&mut d, features, streams)?.into();
                    if !attrs.xattrs.complete {
                        return bad("protocol error: truncated DATA record or incomplete file xattrs");
                    }
                }
                if features & acls::NATIVE_ACL != 0 {
                    attrs.acls = acls::get_acls(&mut d, T_REG, opts)?.into();
                    if !attrs.acls.complete {
                        return bad("protocol error: truncated DATA record or incomplete file xattrs");
                    }
                }
                crate::perms::apply_attrs(&opts.chmod_rules, &mut attrs, T_REG);
                ids.apply(&mut attrs, opts);
                attrs.mode = file_mode(opts, attrs.mode, dir.compared(idx, before.as_ref()));
                let (contents, size) = match source {
                    // Counted as they are written.
                    Some(contents) => {
                        let (Contents::Local(_, total) | Contents::Twin(_, total)) = contents else { unreachable!() };
                        (contents, total as i64)
                    }
                    None => {
                        let bytes = d.str().map_err(decode_err)?;
                        let start = bytes.as_ptr() as usize - records.as_ptr() as usize;
                        added_bytes += bytes.len() as u64;
                        (Contents::Records(records.clone(), start..start + bytes.len()), bytes.len() as i64)
                    }
                };
                let name = dir.rename_to.clone().unwrap_or_else(|| entry.name.clone());
                let final_path = dir.dest.join(OsStr::from_bytes(&name));
                let target = dir.out.clone().unwrap_or_else(|| Arc::new(DestDir::by_path(&dir.dest)));
                dir.received(idx);
                let code = transferred_code(opts, dir.compared(idx, before.as_ref()), &entry);
                let mut event = taken_event(&code, &event_path, &event_source, T_REG, size, size);
                if let (true, Contents::Records(_, bytes)) = (r.digests, &contents) {
                    event.digest = delta::bytes_digest(&records[bytes.clone()]).ok();
                }
                writes.push(WholeJob {
                    dir: target,
                    before,
                    name,
                    final_path,
                    attrs,
                    contents,
                    event,
                    event_path,
                    link_key,
                    removal: (id, idx),
                });
            }
            rec::CHUNK | rec::LITERAL | rec::COPY => {
                let is_delta = kind != rec::CHUNK;
                let attempt = u32::try_from(d.var().map_err(decode_err)?)
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad attempt"))?;
                let prefix = if !is_delta && resume_enabled { data_prefix(&mut d)? } else { ResumePrefix::default() };
                let offset = i64::try_from(d.var().map_err(decode_err)?)
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk offset"))?;
                let total = i64::try_from(d.var().map_err(decode_err)?)
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk total"))?;
                let mut first = 0u32;
                let mut count = 0u32;
                let bytes = if kind == rec::COPY {
                    first = u32::try_from(d.var().map_err(decode_err)?)
                        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad delta reference"))?;
                    count = u32::try_from(d.var().map_err(decode_err)?)
                        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad delta reference"))?;
                    &[][..]
                } else {
                    d.str().map_err(decode_err)?
                };
                let length = if kind == rec::COPY {
                    let signature = &basis.as_ref().unwrap().signature;
                    signature.length(first, count)
                } else {
                    bytes.len() as i64
                };
                if offset < 0
                    || total < 0
                    || length <= 0
                    || length > total
                    || offset > total - length
                    || (is_delta && bytes.len() > (1 << 16))
                    || (kind == rec::COPY && length > (8 << 20))
                {
                    return bad("protocol error: bad chunk");
                }
                let offered = dir.prefixes.get(&idx);
                if !xs_wire::resume::verified(offered, prefix.size, total, attempt, offset, false) {
                    return bad("protocol error: unverified resume prefix");
                }
                let key = (id, idx, attempt);
                let end = offset + length;
                let infile = match infiles.entry(key) {
                    Entry::Occupied(occupied) => occupied.into_mut(),
                    Entry::Vacant(vacant) => {
                        if prefix.size > 0 {
                            added_bytes += prefix.size as u64;
                            // What was here is not sent.
                            crate::progress::stats().matched_bytes.fetch_add(prefix.size as u64, Ordering::Relaxed);
                        }
                        let restore =
                            if prefix.size > 0 { offered.copied().unwrap_or_default() } else { ResumePrefix::default() };
                        vacant.insert(open_infile(
                            dir,
                            &entry,
                            total,
                            before,
                            link_key.clone(),
                            restore,
                            resume_digest,
                            is_delta,
                            moved,
                            attempt,
                            r,
                        )?)
                    }
                };
                // The file's end may be read first, by another worker. One that could not be read
                // whole ends with the size it came to, which is less than its chunks say.
                let current = infile.total.unwrap_or(total);
                let strict = match infile.status {
                    None => true,
                    Some(status) => {
                        if is_delta {
                            status == 0
                        } else {
                            status != 2
                        }
                    }
                };
                if end > current || (strict && total != current) {
                    return bad("protocol error: inconsistent file size");
                }
                if infile.prefix != prefix.size || infile.delta != is_delta {
                    return bad("protocol error: inconsistent transfer method");
                }
                if !reserve_chunk(&mut infile.chunks, offset, end) {
                    return bad("protocol error: overlapping file chunks");
                }
                // A verified prefix was required before writing the existing inode. Drain
                // this attempt without modifying the file if that prefix changed.
                if infile.inplace && !infile.prefix_ok {
                    add_range(&mut infile.ranges, offset, end);
                    continue;
                }
                if is_delta {
                    let basis = basis.as_ref().unwrap();
                    if infile.ok {
                        let block = i64::from(basis.signature.block_size);
                        let written = if count != 0 && infile.cloned && offset == i64::from(first) * block {
                            Ok(())
                        } else if count != 0 {
                            let mut scratch = Vec::new();
                            let mut at = offset;
                            let mut written = Ok(());
                            for index in first..first + count {
                                if let Err(error) = basis.read_block(index, &mut scratch) {
                                    written = Err(error);
                                    break;
                                }
                                if let Err(error) = write_out(infile, &scratch, at as u64) {
                                    written = Err(error);
                                    break;
                                }
                                at += scratch.len() as i64;
                            }
                            written
                        } else {
                            write_out(infile, bytes, offset as u64)
                        };
                        if written.is_err() {
                            infile.ok = false;
                        }
                    }
                    add_range(&mut infile.ranges, offset, end);
                    infile.note_kept();
                    added_bytes += length as u64;
                    infile.slot.add(length as u64);
                    if kind == rec::COPY {
                        crate::progress::stats().matched_bytes.fetch_add(length as u64, Ordering::Relaxed);
                    }
                } else {
                    infile.pending += 1;
                    let start = bytes.as_ptr() as usize - records.as_ptr() as usize;
                    // Counted when the write completes (`apply_write`), not here: on a slow
                    // destination a queued range is not yet anywhere but this process.
                    pool.submit(
                        infile.file.as_raw_fd(),
                        records.clone(),
                        start..start + bytes.len(),
                        offset..end,
                        key,
                        infile.layout(),
                    );
                }
            }
            rec::END | rec::DELTA_END => {
                let is_delta = kind == rec::DELTA_END;
                let attempt = u32::try_from(d.var().map_err(decode_err)?)
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad attempt"))?;
                let prefix = if !is_delta && resume_enabled { data_prefix(&mut d)? } else { ResumePrefix::default() };
                let total = i64::try_from(d.var().map_err(decode_err)?)
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad file total"))?;
                let status = d.byte().map_err(decode_err)?;
                let mut attrs = protocol::get_file_attrs(&mut d, features)?;
                if features & feature::XATTRS != 0 {
                    attrs.xattrs = xattr::get_xattrs(&mut d, features, streams)?.into();
                    if !attrs.xattrs.complete {
                        return bad("protocol error: truncated DATA record or incomplete file xattrs");
                    }
                }
                if features & acls::NATIVE_ACL != 0 {
                    attrs.acls = acls::get_acls(&mut d, T_REG, opts)?.into();
                    if status == 0 && !attrs.acls.complete {
                        return bad("protocol error: bad file completion");
                    }
                }
                crate::perms::apply_attrs(&opts.chmod_rules, &mut attrs, T_REG);
                ids.apply(&mut attrs, opts);
                let mut delta_sum = xs_wire::algorithms::Sum::default();
                if is_delta {
                    delta_sum = ChecksumSuite::from_features(features).delta.digest.get(&mut d).map_err(decode_err)?;
                }
                if status > 2 || total < 0 {
                    return bad("protocol error: bad file completion");
                }
                let offered = dir.prefixes.get(&idx);
                if !xs_wire::resume::verified(offered, prefix.size, total, attempt, 0, true) {
                    return bad("protocol error: unverified resume prefix");
                }
                let key = (id, idx, attempt);
                let infile = match infiles.entry(key) {
                    Entry::Occupied(occupied) => occupied.into_mut(),
                    Entry::Vacant(vacant) => {
                        if prefix.size > 0 {
                            added_bytes += prefix.size as u64;
                            // What was here is not sent.
                            crate::progress::stats().matched_bytes.fetch_add(prefix.size as u64, Ordering::Relaxed);
                        }
                        let restore =
                            if prefix.size > 0 { offered.copied().unwrap_or_default() } else { ResumePrefix::default() };
                        vacant.insert(open_infile(
                            dir,
                            &entry,
                            total,
                            before,
                            link_key.clone(),
                            restore,
                            resume_digest,
                            is_delta,
                            moved,
                            attempt,
                            r,
                        )?)
                    }
                };
                if infile.prefix != prefix.size || infile.delta != is_delta {
                    return bad("protocol error: inconsistent transfer method");
                }
                if infile.status.is_some() {
                    return bad("protocol error: duplicate file completion");
                }
                if let Some(current) = infile.total {
                    let strict = status != 2;
                    if total > current || (strict && total != current) {
                        return bad("protocol error: inconsistent file size");
                    }
                    if infile.chunks.iter().next_back().map(|(_, &end)| end > total).unwrap_or(false) {
                        return bad("protocol error: inconsistent file size");
                    }
                }
                infile.total = Some(total);
                attrs.mode = file_mode(opts, attrs.mode, dir.compared(idx, infile.before.as_ref()));
                infile.attrs = Some(attrs);
                infile.status = Some(status);
                infile.delta_sum = delta_sum;
            }
            rec::FAIL => {
                dir.received(idx);
                r.twin_done((id, idx), None)?;
            }
            _ => return bad("protocol error: unknown DATA record"),
        }
        release_finished(dirs, id, &r.held);
    }
    Ok(added_bytes)
}

/// Record a completed range write, and count its bytes as transferred: written, and with
/// `--fsync` (or on a removable destination) written out to the device.
pub(super) fn apply_write(
    r: Option<&Receiving>,
    done: WriteDone,
    infiles: &mut HashMap<(u32, u32, u32), InFile>,
) -> io::Result<Option<(u32, u32, u32)>> {
    let bytes = (done.end - done.start).max(0) as u64;
    let count = |bytes: u64| {
        if let Some(r) = r {
            r.progress_bytes.fetch_add(bytes, Ordering::Relaxed);
            crate::progress::stats().done_bytes.fetch_add(bytes, Ordering::Relaxed);
        }
    };
    let Some(infile) = infiles.get_mut(&done.key) else {
        done.result?;
        count(bytes);
        return Ok(None);
    };
    // A failed write has returned too: counted before its error goes up, or `settle` would
    // wait for it forever (a full disk hung the transfer instead of ending it).
    infile.pending = infile.pending.saturating_sub(1);
    if let Err(error) = done.result {
        return Err(write_error(&infile.final_path, error));
    }
    count(bytes);
    infile.slot.add(bytes);
    add_range(&mut infile.ranges, done.start, done.end);
    infile.note_kept();
    Ok(Some(done.key))
}

pub(super) fn settle(infiles: &mut HashMap<(u32, u32, u32), InFile>, pool: &WritePool) {
    while infiles.values().any(|infile| infile.pending > 0) {
        let Some(done) = pool.recv_done() else { break };
        let _ = apply_write(None, done, infiles);
    }
}

/// The C++ cleanup path: with --partial, keep the contiguous prefix and rename
/// it over the destination; otherwise remove the temporary file. `failure` is the code the
/// transfer failed with: after a failed write (11), as on a full disk, nothing is kept that
/// was not asked for.
pub(super) fn cleanup_partial(infiles: &mut HashMap<(u32, u32, u32), InFile>, opts: &Options, failure: Option<i32>) {
    let keeping = !(opts.keeps_large() && failure == Some(11));
    for (_, mut infile) in infiles.drain() {
        if infile.finished {
            continue;
        }
        let keep = infile.worth_keeping(opts).filter(|_| keeping && infile.status != Some(1));
        if keep.is_some_and(|length| infile.keep(length, opts)) {
            continue;
        }
        infile.discard();
    }
}

/// Publish a file once its END has arrived and every queued range write has
/// returned; a failed attempt is removed only after its writes have drained.
pub(super) fn finish_ready(
    r: &Receiving,
    dirs: &mut [Option<Box<RecvDir>>],
    infiles: &mut HashMap<(u32, u32, u32), InFile>,
    key: (u32, u32, u32),
) -> io::Result<u64> {
    let opts = r.opts;
    let Some((pending, status, total, prefix, prefix_ok, delta, delta_sum, ok)) = infiles.get(&key).map(|infile| {
        (
            infile.pending,
            infile.status,
            infile.total.unwrap_or(0),
            infile.prefix,
            infile.prefix_ok,
            infile.delta,
            infile.delta_sum,
            infile.ok,
        )
    }) else {
        return Ok(0);
    };
    if pending != 0 {
        return Ok(0);
    }
    let Some(status) = status else {
        return Ok(0);
    };
    // Completion is published only after every byte range has arrived; END can
    // precede the COPY records it authorizes.
    if !infiles.get(&key).map(|infile| covered_from(&infile.ranges, prefix, total)).unwrap_or(false) {
        return Ok(0);
    }
    // A source that changed between attempts ends with status 1. The sender will
    // resend the same file; a delta retry waits for our acknowledgment first.
    if status == 1 {
        let mut infile = infiles.remove(&key).unwrap();
        infile.discard();
        if delta {
            let mut ack = Encoder::new();
            ack.var(u64::from(key.0)).var(u64::from(key.1));
            r.tx.send(frame_type::DELTA_RETRY_ACK, ack.bytes)?;
        }
        return Ok(0);
    }
    let verified = if delta && status == 0 && prefix_ok && ok {
        let file = &infiles.get(&key).unwrap().file;
        // The last sparse range may have been all zeros beyond the current end.
        if opts.sparse && file.metadata()?.len() < total as u64 {
            file.set_len(total as u64)?;
        }
        let digest = ChecksumSuite::from_features(r.features).delta.digest;
        delta::verify_file(file, total, delta_sum, digest, r.opts.delta_seed).unwrap_or(false)
    } else {
        true
    };
    let fits = !opts.immutable || !(prefix_ok && status == 0 && ok && verified) || {
        let infile = infiles.get(&key).unwrap();
        // The last sparse range may have been all zeros beyond the current end.
        if infile.file.metadata()?.len() != total as u64 {
            infile.file.set_len(total as u64)?;
        }
        let name = infile.final_path.file_name().unwrap_or_default().as_bytes();
        let fits = crate::immutable::file_fits(name, &infile.file).unwrap_or(false);
        if !fits {
            r.wrong_content(&infile.final_path);
        }
        fits
    };
    if !prefix_ok || status != 0 || !ok || !verified || !fits {
        let mut infile = infiles.remove(&key).unwrap();
        r.partial_failure.store(true, Ordering::Relaxed);
        let keep = infile.worth_keeping(opts).filter(|_| status == 2);
        let kept = keep.is_some_and(|length| infile.keep(length, opts));
        if !kept {
            infile.discard();
        }
        // Only now: the directory's finals may follow at once, and must come after this.
        if let Some(dir) = dirs.get_mut(key.0 as usize).and_then(Option::as_mut) {
            dir.received(key.1);
            dir.bases.remove(&key.1);
        }
        release_finished(dirs, key.0, &r.held);
        r.twin_done((key.0, key.1), None)?;
        return Ok(0);
    }
    let infile = infiles.get_mut(&key).unwrap();
    match finish_infile(infile, opts) {
        Ok(true) => {}
        Ok(false) => return Ok(0),
        // Its new name was refused: a failed file, taken care of above.
        Err(error) if refused(&error) => {
            infile.ok = false;
            r.write_refused(&infile.final_path, error);
            return finish_ready(r, dirs, infiles, key);
        }
        Err(error) => return Err(named(&infile.final_path, error)),
    }
    // XDO-05.1: what is now on disk, whichever workers wrote its ranges.
    let digest = if r.digests && !infile.device { delta::file_digest(&infile.file, total).ok().flatten() } else { None };
    let entry = infile.entry.clone();
    let mut before = infile.before;
    let event_path = infile.event_path.clone();
    let link_key = infile.link_key.clone();
    r.twin_done((key.0, key.1), Some(&infile.final_path))?;
    infiles.remove(&key);
    if let Some(dir) = dirs.get_mut(key.0 as usize).and_then(Option::as_mut) {
        before = dir.compared(key.1, before.as_ref()).cloned();
        dir.received(key.1);
        dir.bases.remove(&key.1);
    }
    release_finished(dirs, key.0, &r.held);
    r.confirm(&[(key.0, key.1)])?;
    let code = transferred_code(opts, before.as_ref(), &entry);
    let mut event = taken_event(&code, &event_path, &entry.output_source, T_REG, total, total);
    event.digest = digest;
    r.emit_or_defer(link_key.as_ref(), &event_path, event)?;
    Ok(1)
}

/// `--dedup`: finish the files that others wait for. A finished write is otherwise noticed when
/// the next data comes, and the sender may wait for the answer before it sends any.
pub(super) fn settle_waited(
    r: &Receiving,
    dirs: &mut [Option<Box<RecvDir>>],
    infiles: &mut HashMap<(u32, u32, u32), InFile>,
    pool: &WritePool,
) -> io::Result<u64> {
    let Some(twins) = &r.twins else { return Ok(0) };
    let mut files = 0;
    while infiles.iter().any(|(key, infile)| infile.status.is_some() && infile.pending != 0 && twins.waited((key.0, key.1))) {
        let Some(done) = pool.recv_done() else { break };
        if let Some(key) = apply_write(Some(r), done, infiles)? {
            files += finish_ready(r, dirs, infiles, key)?;
        }
    }
    Ok(files)
}

pub(super) fn drain_writes(
    r: &Receiving,
    dirs: &mut [Option<Box<RecvDir>>],
    infiles: &mut HashMap<(u32, u32, u32), InFile>,
    pool: &WritePool,
) -> io::Result<u64> {
    let mut files = 0;
    while let Some(done) = pool.try_done() {
        if let Some(key) = apply_write(Some(r), done, infiles)? {
            files += finish_ready(r, dirs, infiles, key)?;
        }
    }
    // An END can arrive after the last write already completed. Try every
    // settled entry, not only those whose completion this call observed.
    let keys: Vec<_> = infiles.keys().copied().collect();
    for key in keys {
        files += finish_ready(r, dirs, infiles, key)?;
    }
    Ok(files)
}

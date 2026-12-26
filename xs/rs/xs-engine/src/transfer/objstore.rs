//! Object storage as an endpoint (F12). The client starts `xs --server --object-store`
//! beside itself, as it starts a local peer, and talks the usual protocol to it; that server
//! keeps the files in an S3 bucket (s3.rs) instead of a directory.
//!
//! Layout: the file `REL` under `s3://BUCKET/PREFIX/` is the object `PREFIX/REL`. Its mtime,
//! mode, uid and gid are kept in the object's metadata, mtime as rclone writes it
//! (`x-amz-meta-mtime: SECONDS.NANOSECONDS`). A symlink is an object holding its target,
//! with a symlink's mode. Directories have no objects: they are what the keys imply, and an
//! index object (`PREFIX/.xs-index`) keeps their attributes, empty ones included, with
//! every file's metadata, so that a run need not ask for each object's. An entry of the
//! index counts only while its object's size and ETag are still the listed ones.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use xs_wire::io_control::IoControl;
use xs_wire::output::file_type;
use xs_wire::{Decoder, Encoder, OutputEvent};

use crate::protocol::{
    self, bad, decode_err, feature, frame_type, msg_kind, rec, Attrs, EntryMeta, Options, T_DIR, T_LNK, T_REG,
};
use crate::s3::{Client, Head, Location, Object};

use super::event::{directory_event, progress_ack, taken_event};
use super::msg_code;
use super::outbox::{FrameOut, FrameTx};
use super::receiver::data::decode_data;
use super::receiver::dir::{file_requests, parse_dir, unsafe_link, DirectoryBudget, DirectoryCharge, ParsedDir};

/// What an object store can do: no hard links, xattrs, ACLs, devices, resumed or delta
/// transfers, and nothing a journal or index of a directory would need.
pub const FEATURES: u64 = feature::CORE
    | feature::ZSTD
    | feature::IDMAP
    | feature::SAFE_LINKS
    | feature::IO_CONTROL
    | feature::DIR_CHILDREN
    | feature::COMPRESS_POLICY
    | feature::OUTPUT
    | feature::DIR_OUTPUT
    | feature::FILTERS
    | feature::LIST
    | feature::RELATIVE
    | feature::FILES_FROM
    | feature::PROGRESS_ACK
    | feature::TOTALS
    | feature::DELETE_AFTER
    | feature::DRY_RUN
    | feature::DELETE_GUARD;

const INDEX_NAME: &str = ".xs-index";
const INDEX_MAGIC: &[u8] = b"XSIX1\n";
/// Parts of a large upload, and the ranges a large download reads (S3 allows 10,000 parts).
const PART: u64 = 8 << 20;
const MAX_PARTS: u64 = 10_000;
/// Requests in flight: HEADs, uploads, downloads, deletions.
const WORKERS: usize = 8;
/// rsync's "some files could not be transferred", and "error in socket I/O" for a store
/// that cannot be reached.
const PARTIAL: i32 = 23;
const UNREACHABLE: i32 = 10;

/// What the store knows of one path: a file or symlink (an object), or a directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Meta {
    kind: u8,
    mode: u32,
    mtime: i64,
    mtime_ns: u32,
    uid: u32,
    gid: u32,
    size: u64,
    etag: String,
    link: Vec<u8>,
    /// An XXH3-128, low and high.
    sum: Option<[u64; 2]>,
}

impl Meta {
    fn from_attrs(kind: u8, attrs: &Attrs, size: u64) -> Meta {
        Meta {
            kind,
            mode: attrs.mode & 0o7777,
            mtime: attrs.mtime,
            mtime_ns: attrs.mtime_ns,
            uid: attrs.uid,
            gid: attrs.gid,
            size,
            ..Meta::default()
        }
    }

    fn attrs(&self) -> Attrs {
        Attrs {
            mode: self.mode,
            uid: self.uid,
            gid: self.gid,
            mtime: self.mtime,
            mtime_ns: self.mtime_ns,
            size: self.size as i64,
            ..Attrs::default()
        }
    }

    fn use_receiver_mtime(&mut self, before: Option<&Self>) {
        if let Some(before) = before {
            (self.mtime, self.mtime_ns) = (before.mtime, before.mtime_ns);
        } else {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            (self.mtime, self.mtime_ns) = (now.as_secs() as i64, now.subsec_nanos());
        }
    }

    /// The object's `x-amz-meta-*` headers.
    fn headers(&self) -> Vec<(String, String)> {
        let kind_bits = if self.kind == T_LNK { 0o120000 } else { 0o100000 };
        let mut headers = vec![
            ("x-amz-meta-mtime".to_string(), format!("{}.{:09}", self.mtime, self.mtime_ns)),
            ("x-amz-meta-mode".to_string(), format!("{:o}", kind_bits | (self.mode & 0o7777))),
            ("x-amz-meta-uid".to_string(), self.uid.to_string()),
            ("x-amz-meta-gid".to_string(), self.gid.to_string()),
        ];
        if let Some(sum) = self.sum {
            headers.push(("x-amz-meta-xs-sum".to_string(), format!("{:016x}{:016x}", sum[1], sum[0])));
        }
        headers
    }

    /// What an object's metadata says, with what anything left out defaults to.
    fn from_head(head: &Head) -> Meta {
        let (default_uid, default_gid) = crate::ffi::current_ids();
        let mode = head.meta.get("mode").and_then(|mode| u32::from_str_radix(mode, 8).ok());
        let kind = if mode.is_some_and(|mode| mode & 0o170000 == 0o120000) { T_LNK } else { T_REG };
        let (mtime, mtime_ns) = head.meta.get("mtime").and_then(|text| parse_mtime(text)).unwrap_or((head.modified, 0));
        let sum = head
            .meta
            .get("xs-sum")
            .filter(|text| text.len() == 32)
            .and_then(|text| Some([u64::from_str_radix(&text[16..], 16).ok()?, u64::from_str_radix(&text[..16], 16).ok()?]));
        Meta {
            kind,
            mode: mode.map_or(if kind == T_LNK { 0o777 } else { 0o644 }, |mode| mode & 0o7777),
            mtime,
            mtime_ns,
            uid: head.meta.get("uid").and_then(|uid| uid.parse().ok()).unwrap_or(default_uid),
            gid: head.meta.get("gid").and_then(|gid| gid.parse().ok()).unwrap_or(default_gid),
            size: head.size,
            etag: head.etag.clone(),
            link: Vec::new(),
            sum,
        }
    }
}

/// `SECONDS[.FRACTION]`, as rclone and this module write mtimes.
fn parse_mtime(text: &str) -> Option<(i64, u32)> {
    let (secs, fraction) = text.trim().split_once('.').unwrap_or((text.trim(), ""));
    let secs: i64 = secs.parse().ok()?;
    let digits: String = fraction.chars().take_while(char::is_ascii_digit).take(9).collect();
    let nanos = if digits.is_empty() { 0 } else { format!("{digits:0<9}").parse().ok()? };
    Some((secs, nanos))
}

/// `-c`'s digest of a file, which is always XXH3-128 here: FEATURES has no BLAKE3.
fn two_words(entry: &EntryMeta) -> [u64; 2] {
    entry.sum.as_deref().map_or([0, 0], |sum| [sum[0], sum[1]])
}

fn encode_index(entries: &BTreeMap<String, Meta>) -> Vec<u8> {
    let mut body = Encoder::new();
    body.var(entries.len() as u64);
    for (rel, meta) in entries {
        body.str(rel.as_bytes()).byte(meta.kind).var(meta.mode as u64).svar(meta.mtime).var(meta.mtime_ns as u64);
        body.var(meta.uid as u64).var(meta.gid as u64).var(meta.size).str(meta.etag.as_bytes()).str(&meta.link);
        match meta.sum {
            Some(sum) => {
                body.byte(1).raw(&sum[0].to_le_bytes()).raw(&sum[1].to_le_bytes());
            }
            None => {
                body.byte(0);
            }
        }
    }
    let mut out = INDEX_MAGIC.to_vec();
    let mut header = Encoder::new();
    header.var(body.bytes.len() as u64);
    out.extend_from_slice(&header.bytes);
    match crate::ffi::zstd_compress_exact(&body.bytes, 3) {
        Ok(compressed) => out.extend_from_slice(&compressed),
        Err(_) => return Vec::new(),
    }
    out
}

#[cfg(fuzzing)]
pub(super) fn fuzz_decode_index(bytes: &[u8]) {
    let _ = decode_index(bytes);
}

fn decode_index(bytes: &[u8]) -> Option<BTreeMap<String, Meta>> {
    let rest = bytes.strip_prefix(INDEX_MAGIC)?;
    let mut d = Decoder::new(rest);
    let raw = usize::try_from(d.var().ok()?).ok().filter(|&raw| raw <= 1 << 30)?;
    let body = crate::ffi::zstd_decompress(d.rest(), raw).ok()?;
    let mut d = Decoder::new(&body);
    let count = d.var().ok()?;
    let mut entries = BTreeMap::new();
    for _ in 0..count {
        let rel = String::from_utf8(d.str().ok()?.to_vec()).ok()?;
        let kind = d.byte().ok()?;
        let mode = u32::try_from(d.var().ok()?).ok()?;
        let mtime = d.svar().ok()?;
        let mtime_ns = u32::try_from(d.var().ok()?).ok()?;
        let uid = u32::try_from(d.var().ok()?).ok()?;
        let gid = u32::try_from(d.var().ok()?).ok()?;
        let size = d.var().ok()?;
        let etag = String::from_utf8(d.str().ok()?.to_vec()).ok()?;
        let link = d.str().ok()?.to_vec();
        let sum = match d.byte().ok()? {
            0 => None,
            _ => {
                let bytes = d.raw(16).ok()?;
                Some([u64::from_le_bytes(bytes[..8].try_into().ok()?), u64::from_le_bytes(bytes[8..].try_into().ok()?)])
            }
        };
        entries.insert(rel, Meta { kind, mode, mtime, mtime_ns, uid, gid, size, etag, link, sum });
    }
    Some(entries)
}

/// For a prefix inside a tree another run wrote (`s3://B/P/SUB/` when `P/` has the index):
/// the nearest enclosing index, with what it says of this prefix's paths.
fn ancestor_index(client: &Client, base: &str) -> io::Result<(String, BTreeMap<String, Meta>)> {
    let mut parent = base.trim_end_matches('/');
    while !parent.is_empty() {
        parent = parent.rfind('/').map_or("", |at| &parent[..at]);
        let outer = if parent.is_empty() { String::new() } else { format!("{parent}/") };
        if let Some(bytes) = client.get(&format!("{outer}{INDEX_NAME}"))? {
            return Ok((outer, decode_index(&bytes).unwrap_or_default()));
        }
    }
    Ok(Default::default())
}

/// Whether `rel` is a path this module can stand for: no empty, `.` or `..` component.
fn usable(rel: &str) -> bool {
    !rel.is_empty() && rel.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

fn parent_of(rel: &str) -> &str {
    rel.rfind('/').map_or("", |at| &rel[..at])
}

/// What the bucket holds under one key prefix, as relative paths.
#[derive(Default)]
struct Listing {
    /// The key prefix: empty, or ending in '/'.
    base: String,
    /// Files and symlinks.
    objects: BTreeMap<String, Object>,
    /// Every directory: implied by a key, marked by an object ending in '/', or in the index.
    /// The root is "".
    dirs: BTreeSet<String>,
    /// Each directory's entries: whether a name is an object, a directory, or both.
    children: BTreeMap<String, BTreeMap<String, (bool, bool)>>,
    index: BTreeMap<String, Meta>,
    /// Directories with a marker object (`REL/`), as some tools make for empty ones.
    markers: BTreeSet<String>,
    /// Keys that are no usable path (an empty or `..` component), left alone.
    unusable: usize,
}

impl Listing {
    /// `within` is a path below `base`, or empty: only it and what is in it are listed.
    fn load(client: &Client, base: &str, within: &str) -> io::Result<Listing> {
        let mut listing = Listing { base: base.to_string(), ..Listing::default() };
        let tree = if within.is_empty() { String::new() } else { format!("{within}/") };
        let own_index = format!("{tree}{INDEX_NAME}");
        let mut index_object = None;
        for object in client.list(&format!("{base}{within}"))? {
            let Some(rel) = object.key.strip_prefix(base).map(str::to_string) else {
                continue;
            };
            // The store lists `ab` for `a` too.
            if !within.is_empty() && rel != within && !rel.starts_with(&tree) {
                continue;
            }
            if rel == own_index {
                index_object = Some(object);
                continue;
            }
            // Another tree's index, inside this one.
            if rel.ends_with(&format!("/{INDEX_NAME}")) {
                continue;
            }
            if let Some(dir) = rel.strip_suffix('/') {
                if dir.is_empty() {
                    continue;
                }
                if usable(dir) {
                    listing.add_dir(dir);
                    listing.markers.insert(dir.to_string());
                } else {
                    listing.unusable += 1;
                }
                continue;
            }
            if !usable(&rel) {
                listing.unusable += 1;
                continue;
            }
            listing.add(&rel, false);
            listing.objects.insert(rel, object);
        }
        let (outer, entries) = if let Some(object) = index_object {
            let bytes = client.get_range(&object.key, &object.etag, 0, object.size)?;
            (format!("{base}{tree}"), decode_index(&bytes).unwrap_or_default())
        } else {
            ancestor_index(client, &format!("{base}{tree}"))?
        };
        for (rel, meta) in entries {
            // From paths below the index to paths below `base`: `base` itself, what is in it, and
            // with `within` only that, what is in it and the directories on the way to it.
            let key = format!("{outer}{rel}");
            let key = key.trim_end_matches('/');
            let rel = if key == base.trim_end_matches('/') { Some("") } else { key.strip_prefix(base) };
            let Some(rel) = rel else { continue };
            let wanted = within.is_empty() || rel == within || rel.starts_with(&tree) || tree.starts_with(&format!("{rel}/"));
            // A file with a slash after its name is no directory to start from.
            if wanted && (!rel.is_empty() || meta.kind == T_DIR) {
                listing.index.insert(rel.to_string(), meta);
            }
        }
        let dirs: Vec<String> = listing.index.iter().filter(|(_, m)| m.kind == T_DIR).map(|(rel, _)| rel.clone()).collect();
        for dir in dirs.iter().filter(|dir| usable(dir)) {
            listing.add_dir(dir);
        }
        listing.dirs.insert(String::new());
        Ok(listing)
    }

    fn add_dir(&mut self, rel: &str) {
        self.add(rel, true);
    }

    /// Note `rel` and every directory above it.
    fn add(&mut self, rel: &str, is_dir: bool) {
        let mut rel = rel;
        let mut dir = is_dir;
        loop {
            if dir {
                self.dirs.insert(rel.to_string());
            }
            let parent = parent_of(rel);
            let name = if parent.is_empty() { rel } else { &rel[parent.len() + 1..] };
            let entry = self.children.entry(parent.to_string()).or_default().entry(name.to_string()).or_default();
            if dir {
                entry.1 = true;
            } else {
                entry.0 = true;
            }
            if parent.is_empty() {
                break;
            }
            rel = parent;
            dir = true;
        }
    }

    /// The index's word on an object, while its size and ETag are still the listed ones.
    fn trusted(&self, rel: &str) -> Option<Meta> {
        let object = self.objects.get(rel)?;
        self.index.get(rel).filter(|meta| meta.kind != T_DIR && meta.size == object.size && meta.etag == object.etag).cloned()
    }

    fn key(&self, rel: &str) -> String {
        format!("{}{rel}", self.base)
    }
}

/// Run `work` on each item with up to `threads` threads.
fn par_each<T: Sync>(items: &[T], threads: usize, work: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads.min(items.len()) {
            crate::context::spawn_scoped(scope, || loop {
                let at = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(at) else {
                    break;
                };
                work(item);
            });
        }
    });
}

/// The metadata of each object in `rels`: the index's, or else the object's own (HEAD), with
/// a symlink's target read from its body.
fn resolve(client: &Client, listing: &Listing, rels: &[String], threads: usize) -> io::Result<HashMap<String, Meta>> {
    let found = Mutex::new(HashMap::new());
    let failure = Mutex::new(None);
    let unknown: Vec<&String> = rels.iter().filter(|rel| listing.trusted(rel).is_none()).collect();
    par_each(&unknown, threads, |rel| {
        let key = listing.key(rel);
        let result = client.head(&key).and_then(|head| {
            let Some(head) = head else {
                return Ok(None);
            };
            let mut meta = Meta::from_head(&head);
            if meta.kind == T_LNK {
                meta.link = client.get_range(&key, &head.etag, 0, head.size)?;
            }
            Ok(Some(meta))
        });
        match result {
            Ok(Some(meta)) => {
                found.lock().unwrap().insert((*rel).clone(), meta);
            }
            Ok(None) => {}
            Err(error) => {
                failure.lock().unwrap().get_or_insert(error);
            }
        }
    });
    if let Some(error) = failure.into_inner().unwrap() {
        return Err(error);
    }
    let mut found = found.into_inner().unwrap();
    for rel in rels {
        if let Some(meta) = listing.trusted(rel) {
            found.insert(rel.clone(), meta);
        }
    }
    Ok(found)
}

fn send_msg(tx: &FrameTx, kind: u8, code: i32, text: String) {
    let message = xs_wire::Message { kind, code: code as u64, text };
    let _ = tx.send(frame_type::MSG, message.encode());
}

/// Before the transfer starts: say why it cannot, and end.
fn refuse<W: Write + Send + 'static>(output: FrameOut<W>, code: i32, text: String) -> io::Result<i32> {
    send_msg(&output.tx(), msg_kind::FATAL, code, text);
    let _ = output.finish();
    Ok(code)
}

fn same_secs(opts: &Options, a: i64, b: i64) -> bool {
    if opts.modify_window == 0 {
        a == b
    } else {
        a.abs_diff(b) <= opts.modify_window.unsigned_abs()
    }
}

/// The itemized code of a file written over `before`, as `transferred_code` gives it.
fn file_code(opts: &Options, before: Option<&Meta>, after: &Meta) -> Vec<u8> {
    let mut code = *b"<f+++++++++";
    if let Some(before) = before.filter(|before| before.kind == T_REG) {
        code[2..].fill(b'.');
        if opts.checksum {
            code[2] = b'c';
        }
        if before.size != after.size {
            code[3] = b's';
        }
        if !opts.times {
            code[4] = b'T';
        } else if before.mtime != after.mtime {
            code[4] = b't';
        }
        if opts.perms && before.mode != after.mode {
            code[5] = b'p';
        }
        if opts.group && before.gid != after.gid {
            code[7] = b'g';
        }
    }
    code.to_vec()
}

/// The itemized code of an entry whose contents stay and whose metadata changes, if any does.
fn metadata_change(opts: &Options, letter: u8, before: &Meta, after: &Meta) -> Option<Vec<u8>> {
    let mut code = *b".f.........";
    code[1] = letter;
    let mut changed = false;
    if opts.preserve_mtime(after.kind) && (before.mtime, before.mtime_ns) != (after.mtime, after.mtime_ns) {
        if before.mtime != after.mtime {
            code[4] = b't';
        }
        changed = true;
    }
    if opts.perms && before.mode != after.mode {
        code[5] = b'p';
        changed = true;
    }
    if opts.owner && before.uid != after.uid {
        code[6] = b'o';
        changed = true;
    }
    if opts.group && before.gid != after.gid {
        code[7] = b'g';
        changed = true;
    }
    changed.then(|| code.to_vec())
}

/// The metadata a file keeps when its contents stay: what this transfer preserves of the
/// source's, the rest as it was.
fn kept_metadata(opts: &Options, before: &Meta, attrs: &Attrs) -> Meta {
    let mut after = before.clone();
    if opts.preserve_mtime(before.kind) {
        (after.mtime, after.mtime_ns) = (attrs.mtime, attrs.mtime_ns);
    }
    if opts.perms {
        after.mode = attrs.mode & 0o7777;
    }
    if opts.owner {
        after.uid = attrs.uid;
    }
    if opts.group {
        after.gid = attrs.gid;
    }
    after
}

// ---------------------------------------------------------------------------------------
// Upload: the store as the receiver.
// ---------------------------------------------------------------------------------------

/// A large file being uploaded in parts. Parts go up as they fill; the last part's worker, or
/// END, joins them.
struct Multi {
    key: String,
    rel: String,
    headers: Vec<(String, String)>,
    state: Mutex<MultiState>,
}

#[derive(Default)]
struct MultiState {
    upload: Option<String>,
    etags: BTreeMap<u32, String>,
    outstanding: usize,
    /// Set by END: the file's final metadata and its event.
    finish: Option<(Meta, OutputEvent)>,
    failed: bool,
}

// One per upload, moved once: its size does not matter.
#[allow(clippy::large_enum_variant)]
enum Job {
    Put { rel: String, key: String, body: Vec<u8>, meta: Meta, event: OutputEvent },
    Part { file: Arc<Multi>, number: u32, body: Vec<u8> },
    Complete { file: Arc<Multi> },
    Abort { file: Arc<Multi> },
}

/// A large file's parts as they arrive.
struct Large {
    total: u64,
    part: u64,
    parts: HashMap<u64, (Vec<u8>, u64)>,
    multi: Option<Arc<Multi>>,
    received: u64,
}

impl Large {
    fn part_len(&self, number: u64) -> u64 {
        (self.total - number * self.part).min(self.part)
    }
}

/// A listing this run received, kept for its data and for --delete.
struct UpDir {
    rel: String,
    entries: Vec<EntryMeta>,
    names: Vec<String>,
    needed: HashSet<u32>,
    before: HashMap<u32, Meta>,
    nodelete: bool,
    _charge: DirectoryCharge,
}

/// What the uploading workers share with the reader.
struct Up<'a> {
    opts: &'a Options,
    client: &'a Client,
    tx: FrameTx,
    features: u64,
    listing: Listing,
    /// What this run learned or changed, for the index: `None` is deleted.
    changes: Mutex<BTreeMap<String, Option<Meta>>>,
    /// Metadata read from the objects themselves.
    known: Mutex<HashMap<String, Meta>>,
    files: AtomicU64,
    dirs: AtomicU64,
    links: AtomicU64,
    deleted: AtomicU64,
    bytes: AtomicU64,
    partial: AtomicBool,
}

impl Up<'_> {
    fn emit(&self, event: OutputEvent) {
        if self.features & feature::OUTPUT != 0 {
            let _ = self.tx.send(frame_type::OUTPUT, event.encode(self.features).payload);
        }
    }

    fn error(&self, text: String) {
        self.partial.store(true, Ordering::Relaxed);
        send_msg(&self.tx, msg_kind::ERROR, 0, text);
    }

    fn notice(&self, text: String) {
        send_msg(&self.tx, msg_kind::OUT, 0, text);
    }

    fn finished(&self, rel: &str, meta: Meta, event: OutputEvent) {
        let kind = meta.kind;
        let size = meta.size;
        self.changes.lock().unwrap().insert(rel.to_string(), Some(meta));
        if kind == T_LNK {
            self.links.fetch_add(1, Ordering::Relaxed);
        } else {
            self.files.fetch_add(1, Ordering::Relaxed);
            self.bytes.fetch_add(size, Ordering::Relaxed);
        }
        self.emit(event);
    }

    fn run(&self, job: Job) {
        match job {
            Job::Put { rel, key, body, mut meta, event } => match self.client.put(&key, &body, &meta.headers()) {
                Ok(etag) => {
                    meta.etag = etag;
                    self.finished(&rel, meta, event);
                }
                Err(error) => self.error(error.to_string()),
            },
            Job::Part { file, number, body } => {
                let result: io::Result<()> = (|| {
                    let upload = {
                        let mut state = file.state.lock().unwrap();
                        if state.failed {
                            return Ok(());
                        }
                        if state.upload.is_none() {
                            state.upload = Some(self.client.create_multipart(&file.key, &file.headers)?);
                        }
                        state.upload.clone().unwrap()
                    };
                    let etag = self.client.upload_part(&file.key, &upload, number, &body)?;
                    file.state.lock().unwrap().etags.insert(number, etag);
                    Ok(())
                })();
                let complete = {
                    let mut state = file.state.lock().unwrap();
                    state.outstanding -= 1;
                    if let Err(error) = &result {
                        if !state.failed {
                            self.error(error.to_string());
                        }
                        state.failed = true;
                    }
                    state.outstanding == 0 && state.finish.is_some()
                };
                if complete {
                    self.run(Job::Complete { file });
                }
            }
            Job::Complete { file } => {
                let (upload, parts, finish, failed) = {
                    let mut state = file.state.lock().unwrap();
                    let parts: Vec<(u32, String)> = state.etags.iter().map(|(n, e)| (*n, e.clone())).collect();
                    (state.upload.clone(), parts, state.finish.take(), state.failed)
                };
                let Some(upload) = upload else {
                    return;
                };
                if failed {
                    self.client.abort_multipart(&file.key, &upload);
                    return;
                }
                let Some((mut meta, event)) = finish else {
                    return;
                };
                match self.client.complete_multipart(&file.key, &upload, &parts) {
                    Ok(etag) => {
                        meta.etag = etag;
                        self.finished(&file.rel, meta, event);
                    }
                    Err(error) => {
                        self.client.abort_multipart(&file.key, &upload);
                        self.error(error.to_string());
                    }
                }
            }
            Job::Abort { file } => {
                let upload = file.state.lock().unwrap().upload.clone();
                if let Some(upload) = upload {
                    self.client.abort_multipart(&file.key, &upload);
                }
            }
        }
    }
}

fn workers(opts: &Options) -> usize {
    if opts.jobs > 0 {
        (opts.jobs as usize).clamp(1, 64)
    } else {
        WORKERS
    }
}

/// The store as the receiver: compare each listing with the bucket, ask for what differs,
/// upload it, then delete extras (`--delete`) and write the index.
pub fn receive<R: Read, W: Write + Send + 'static>(
    input: &mut R,
    output: W,
    opts: &Options,
    features: u64,
    url: &[u8],
    control: Arc<IoControl>,
) -> io::Result<i32> {
    let mut output = FrameOut::new(output, None, control);
    let location = match Location::parse(url) {
        Ok(location) => location,
        Err(text) => return refuse(output, 1, text),
    };
    let client = match Client::connect(&location.bucket) {
        Ok(client) => client,
        Err(text) => return refuse(output, UNREACHABLE, format!("s3://{}: {text}", location.bucket)),
    };
    let mut identity = Encoder::new();
    identity.str(b"").str(b"").var(0).var(0);
    output.send(frame_type::DEST, &identity.bytes)?;
    let prefix = location.prefix.clone();
    let base = if prefix.is_empty() || prefix.ends_with('/') { prefix.clone() } else { format!("{prefix}/") };
    let listing = match Listing::load(&client, &base, "") {
        Ok(listing) => listing,
        Err(error) => return refuse(output, UNREACHABLE, error.to_string()),
    };
    let keepalive = features & feature::IO_CONTROL != 0;
    let up = Up {
        opts,
        client: &client,
        tx: output.tx(),
        features,
        listing,
        changes: Mutex::new(BTreeMap::new()),
        known: Mutex::new(HashMap::new()),
        files: AtomicU64::new(0),
        dirs: AtomicU64::new(0),
        links: AtomicU64::new(0),
        deleted: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
        partial: AtomicBool::new(false),
    };
    if up.listing.unusable > 0 {
        up.notice(format!(
            "{} object(s) under s3://{}/{base} have names that are no file path (an empty, . or .. part): left alone",
            up.listing.unusable, location.bucket
        ));
    }
    let threads = workers(opts);
    let (jobs, queue) = mpsc::sync_channel::<Job>(threads);
    let queue = Mutex::new(queue);
    let result = std::thread::scope(|scope| {
        let up = &up;
        let queue = &queue;
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                crate::context::spawn_scoped(scope, move || loop {
                    let job = queue.lock().unwrap().recv();
                    match job {
                        Ok(job) => up.run(job),
                        Err(_) => break,
                    }
                })
            })
            .collect();
        let mut reader = UpReader {
            up,
            jobs: Some(jobs),
            prefix: &prefix,
            url,
            dirs: Vec::new(),
            seen: Vec::new(),
            directory_budget: Arc::default(),
            ids: crate::idmap::Receiver::default(),
            large: HashMap::new(),
            single: None,
        };
        let read = reader.read_all(input, &mut output, keepalive);
        // The workers finish what is queued once the queue closes.
        reader.jobs = None;
        for handle in handles {
            let _ = handle.join();
        }
        // Parts of files that never ended are not kept.
        for large in reader.large.values() {
            if let Some(file) = &large.multi {
                if let Some(upload) = file.state.lock().unwrap().upload.clone() {
                    up.client.abort_multipart(&file.key, &upload);
                }
            }
        }
        (read, std::mem::take(&mut reader.dirs), reader.single.take())
    });
    let (read, dirs, single) = result;
    let sender_code = match read {
        Ok(Ok(code)) => code,
        Err(code) => return Ok(code),
        Ok(Err(error)) => {
            let text = error.to_string();
            let code = if text.starts_with(crate::transfer::REFUSE_UNRELATED) { 25 } else { 2 };
            send_msg(&output.tx(), msg_kind::FATAL, code, text);
            let _ = output.finish();
            return Ok(code);
        }
    };
    let mut limited = false;
    if opts.del && single.is_none() {
        limited = delete_extras(&up, &dirs, sender_code != 0);
    }
    if !opts.dry_run && single.is_none() {
        write_index(&up, &base);
    }
    let files = up.files.load(Ordering::Relaxed);
    let mut last = (0, 0, Instant::now());
    progress_ack(&mut output, features, up.bytes.load(Ordering::Relaxed), files, true, &mut last)?;
    let code = if sender_code != 0 {
        sender_code
    } else if limited {
        25
    } else if up.partial.load(Ordering::Relaxed) {
        PARTIAL
    } else {
        0
    };
    if features & feature::TOTALS != 0 {
        let stats = crate::progress::stats();
        stats.done_files.store(files, Ordering::Relaxed);
        stats.done_bytes.store(up.bytes.load(Ordering::Relaxed), Ordering::Relaxed);
        output.send(frame_type::TOTALS, &crate::progress::encoded_totals())?;
    }
    let mut done = Encoder::new();
    done.var(code as u64)
        .var(files)
        .var(up.dirs.load(Ordering::Relaxed))
        .var(up.links.load(Ordering::Relaxed))
        .var(0)
        .var(up.deleted.load(Ordering::Relaxed));
    output.send(frame_type::DONE, &done.bytes)?;
    output.finish()?;
    Ok(code)
}

/// The receiving reader's own state: listings received, and large files being assembled.
struct UpReader<'u, 'a> {
    up: &'u Up<'a>,
    jobs: Option<mpsc::SyncSender<Job>>,
    prefix: &'u str,
    /// The destination as given, for messages.
    url: &'u [u8],
    dirs: Vec<Option<UpDir>>,
    seen: Vec<bool>,
    directory_budget: Arc<DirectoryBudget>,
    ids: crate::idmap::Receiver,
    large: HashMap<(u32, u32), Large>,
    /// A single file named as the destination (`FILE s3://BUCKET/NAME`): its key.
    single: Option<String>,
}

impl UpReader<'_, '_> {
    fn queue(&self, job: Job) -> io::Result<()> {
        match &self.jobs {
            Some(jobs) => jobs.send(job).map_err(|_| io::Error::other("the upload workers stopped")),
            None => Ok(()),
        }
    }

    /// Read until DATA_END; its code. `Err(code)` when the transfer ended otherwise.
    fn read_all<R: Read, W: Write + Send + 'static>(
        &mut self,
        input: &mut R,
        output: &mut FrameOut<W>,
        keepalive: bool,
    ) -> Result<io::Result<i32>, i32> {
        let features = self.up.features;
        let mut last = (0u64, 0u64, Instant::now());
        let requests = file_requests(self.up.opts);
        loop {
            let frame = match protocol::read_checked(input, keepalive, features) {
                Ok(Some(frame)) => frame,
                Ok(None) => return Err(12),
                Err(error) => return Ok(Err(error)),
            };
            let result = match frame.kind {
                frame_type::DIR => {
                    let mut streams = crate::xattr::Incoming::new();
                    match parse_dir(
                        self.up.opts,
                        features,
                        &frame,
                        &mut streams,
                        &self.ids,
                        &mut self.seen,
                        &self.directory_budget,
                        requests.as_ref(),
                    ) {
                        Ok(dir) => self.dir(dir),
                        Err(error) => Err(error),
                    }
                }
                frame_type::DATA => self.data(frame.payload).and_then(|()| {
                    let (bytes, files) = (self.up.bytes.load(Ordering::Relaxed), self.up.files.load(Ordering::Relaxed));
                    progress_ack(output, features, bytes, files, false, &mut last)
                }),
                frame_type::LIST_END => Ok(()),
                frame_type::IDMAP => {
                    self.ids.learn(&frame.payload);
                    Ok(())
                }
                frame_type::DATA_END => {
                    let mut d = Decoder::new(&frame.payload);
                    let code = match d.var().map_err(decode_err) {
                        Ok(code) => i32::try_from(code).unwrap_or(PARTIAL),
                        Err(error) => return Ok(Err(error)),
                    };
                    if !self.large.is_empty() || self.dirs.iter().flatten().any(|dir| !dir.needed.is_empty()) {
                        return Ok(bad("protocol error: incomplete file data"));
                    }
                    return Ok(Ok(code));
                }
                frame_type::MSG => match msg_code(&frame) {
                    Ok(Some(code)) => return Err(code),
                    Ok(None) => Ok(()),
                    Err(error) => Err(error),
                },
                other => bad(format!("protocol error: unexpected frame {other} from sender")),
            };
            if let Err(error) = result {
                return Ok(Err(error));
            }
        }
    }

    fn dir(&mut self, dir: ParsedDir) -> io::Result<()> {
        let up = self.up;
        let opts = up.opts;
        let ParsedDir { id, parent_plus1, pidx, flags, rel, attrs, attr_source, entries, charge, .. } = dir;
        let rel =
            String::from_utf8(rel).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "a directory name is not UTF-8"))?;
        if parent_plus1 == 0 {
            if !rel.is_empty() {
                return bad("protocol error: nonempty root path");
            }
            // xs mirror: a prefix with objects, none named as any of the source's at the top,
            // is a wrong path or direction. Refused before anything is written.
            let top = up.listing.children.get("");
            if opts.refuse_unrelated
                && opts.del
                && flags & protocol::DF_MORE == 0
                && top.is_some_and(|top| !top.is_empty())
                && !entries.is_empty()
                && !entries
                    .iter()
                    .any(|entry| std::str::from_utf8(&entry.name).is_ok_and(|name| top.is_some_and(|top| top.contains_key(name))))
            {
                return Err(io::Error::other(crate::transfer::unrelated_destination(&String::from_utf8_lossy(self.url))));
            }
            // `FILE s3://BUCKET/NAME`: the object is NAME, unless NAME is a directory already.
            if flags & protocol::DF_SINGLE != 0
                && !self.prefix.is_empty()
                && !self.prefix.ends_with('/')
                && up.listing.objects.is_empty()
                && up.listing.index.is_empty()
            {
                self.single = Some(self.prefix.to_string());
            } else if flags & protocol::DF_ATTRS != 0 {
                let created = up.listing.objects.is_empty() && up.listing.dirs.len() <= 1 && up.listing.index.is_empty();
                self.dir_arrived("", &attrs, &attr_source, created);
            }
        } else {
            let parent = self
                .dirs
                .get((parent_plus1 - 1) as usize)
                .and_then(Option::as_ref)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "protocol error: DIR frame before its parent"))?;
            let entry = parent
                .entries
                .get(pidx as usize)
                .filter(|entry| entry.kind == T_DIR)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad parent in DIR frame"))?;
            if crate::scan::join_rel(parent.rel.as_bytes(), &entry.name) != rel.as_bytes() {
                return bad("protocol error: inconsistent directory path");
            }
            let created = !up.listing.dirs.contains(&rel);
            self.dir_arrived(&rel, &attrs, &attr_source, created);
        }
        let mut names = Vec::with_capacity(entries.len());
        for entry in &entries {
            match String::from_utf8(entry.name.clone()) {
                Ok(name) => names.push(name),
                Err(_) => {
                    up.error(format!(
                        "skipping \"{}\": object names must be UTF-8",
                        String::from_utf8_lossy(&crate::scan::join_rel(rel.as_bytes(), &entry.name))
                    ));
                    names.push(String::new());
                }
            }
        }
        // What the bucket has where these entries go: from the index, or asked of each object.
        let rels: Vec<String> = names.iter().filter(|name| !name.is_empty()).map(|name| join(&rel, name)).collect();
        let before: HashMap<String, Meta> = match &self.single {
            Some(key) => match up.client.head(key)? {
                Some(head) => {
                    let mut meta = Meta::from_head(&head);
                    if meta.kind == T_LNK {
                        meta.link = up.client.get_range(key, &head.etag, 0, head.size)?;
                    }
                    names.iter().map(|name| (name.clone(), meta.clone())).collect()
                }
                None => HashMap::new(),
            },
            None => {
                let present: Vec<String> = rels.iter().filter(|rel| up.listing.objects.contains_key(*rel)).cloned().collect();
                let found = resolve(up.client, &up.listing, &present, workers(opts) * 2)?;
                let mut known = up.known.lock().unwrap();
                for (rel, meta) in &found {
                    known.insert(rel.clone(), meta.clone());
                }
                found
            }
        };
        let mut need = Vec::new();
        let mut befores = HashMap::new();
        let mut skipped = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            let name = &names[index];
            if name.is_empty() {
                continue;
            }
            let path = join(&rel, name);
            let lookup = if self.single.is_some() { name } else { &path };
            let existing = before.get(lookup);
            let key = self.single.clone().unwrap_or_else(|| up.listing.key(&path));
            match entry.kind {
                T_DIR => {
                    // Without -r a directory is made, empty; with it, its own listing follows.
                    if !opts.recursive && !up.listing.dirs.contains(&path) {
                        self.dir_arrived(&path, &entry.attrs, &entry.output_source, true);
                    }
                }
                T_REG => {
                    if opts.skips_file(entry.size, entry.attrs.mtime)
                        || (existing.is_some() && opts.ignore_existing)
                        || (existing.is_none() && opts.existing)
                    {
                        continue;
                    }
                    let file = existing.filter(|meta| meta.kind == T_REG);
                    if file.is_some_and(|meta| opts.update && meta.mtime > entry.attrs.mtime) {
                        continue;
                    }
                    let size = entry.size.max(0) as u64;
                    let same = file.is_some_and(|meta| {
                        meta.size == size
                            && if opts.checksum {
                                meta.sum == Some(two_words(entry))
                            } else {
                                opts.size_only || (!opts.ignore_times && same_secs(opts, meta.mtime, entry.attrs.mtime))
                            }
                    });
                    if same {
                        let meta = file.unwrap();
                        let after = kept_metadata(opts, meta, &entry.attrs);
                        if after != *meta {
                            if let Some(code) = metadata_change(opts, b'f', meta, &after).filter(|_| opts.output_attrs) {
                                up.emit(taken_event(&code, path.as_bytes(), &entry.output_source, T_REG, entry.size, 0));
                            }
                            // The object's own metadata is left: the index has the new.
                            if !opts.dry_run {
                                up.changes.lock().unwrap().insert(path.clone(), Some(after));
                            }
                        }
                        continue;
                    }
                    crate::progress::planned(size);
                    need.push(index as u32);
                    if let Some(meta) = existing {
                        befores.insert(index as u32, meta.clone());
                    }
                }
                T_LNK => {
                    if opts.safe_links && unsafe_link(&entry.link, rel.as_bytes()) {
                        continue;
                    }
                    let link = existing.filter(|meta| meta.kind == T_LNK);
                    if link.is_some_and(|meta| meta.link == entry.link) {
                        continue;
                    }
                    if (existing.is_some() && opts.ignore_existing) || (existing.is_none() && opts.existing) {
                        continue;
                    }
                    let code: &[u8] = if link.is_some() { b"cLc........" } else { b"cL+++++++++" };
                    let mut event = taken_event(code, path.as_bytes(), &entry.output_source, T_LNK, entry.size, 0);
                    event.target = entry.link.clone();
                    let mut meta = Meta::from_attrs(T_LNK, &entry.attrs, entry.link.len() as u64);
                    meta.link = entry.link.clone();
                    if opts.omit_link_times {
                        meta.use_receiver_mtime(None);
                    }
                    if opts.dry_run {
                        up.links.fetch_add(1, Ordering::Relaxed);
                        up.emit(event);
                    } else {
                        let body = entry.link.clone();
                        self.queue(Job::Put { rel: path, key, body, meta, event })?;
                    }
                }
                _ => skipped.push(path),
            }
        }
        for path in skipped {
            up.notice(format!("skipping non-regular file \"{path}\""));
        }
        if opts.dry_run {
            for &index in &need {
                let entry = &entries[index as usize];
                let path = join(&rel, &names[index as usize]);
                let after = Meta::from_attrs(T_REG, &entry.attrs, entry.size.max(0) as u64);
                let code = file_code(opts, befores.get(&index), &after);
                up.files.fetch_add(1, Ordering::Relaxed);
                up.bytes.fetch_add(after.size, Ordering::Relaxed);
                up.emit(taken_event(&code, path.as_bytes(), &entry.output_source, T_REG, entry.size, 0));
            }
            need.clear();
        }
        let mut frame = Encoder::new();
        frame.var(id as u64).var(need.len() as u64);
        let mut previous = 0u32;
        for &index in &need {
            frame.var((index - previous) as u64);
            previous = index;
        }
        if self.dirs.len() <= id as usize {
            self.dirs.resize_with(id as usize + 1, || None);
        }
        self.dirs[id as usize] = Some(UpDir {
            rel,
            entries,
            names,
            needed: need.iter().copied().collect(),
            before: befores,
            nodelete: flags & protocol::DF_NODELETE != 0 || self.single.is_some(),
            _charge: charge,
        });
        up.tx.send(frame_type::NEED, frame.bytes)
    }

    /// A directory of the source: reported if it is new, and kept in the index.
    fn dir_arrived(&self, rel: &str, attrs: &Attrs, source: &[u8], created: bool) {
        let up = self.up;
        let opts = up.opts;
        let mut after = Meta::from_attrs(T_DIR, attrs, 0);
        let before = up.listing.index.get(rel).filter(|meta| meta.kind == T_DIR);
        if opts.omit_dir_times {
            after.use_receiver_mtime(before);
        }
        if created {
            up.dirs.fetch_add(1, Ordering::Relaxed);
            if let Some(event) = directory_event(opts, rel.as_bytes(), source, attrs, None, true) {
                up.emit(event);
            }
        } else if let Some(before) = before {
            let wanted = kept_metadata(opts, before, attrs);
            if let Some(code) = metadata_change(opts, b'd', before, &wanted).filter(|_| opts.output_attrs) {
                up.emit(taken_event(&code, rel.as_bytes(), source, file_type::DIR, 0, 0));
            }
        }
        if !opts.dry_run {
            up.changes.lock().unwrap().insert(rel.to_string(), Some(after));
        }
    }

    fn entry(&self, id: u32, idx: u32) -> io::Result<(&UpDir, &EntryMeta)> {
        let dir = self.dirs.get(id as usize).and_then(Option::as_ref);
        match dir.and_then(|dir| dir.entries.get(idx as usize).map(|entry| (dir, entry))) {
            Some((dir, entry)) if dir.needed.contains(&idx) && entry.kind == T_REG => Ok((dir, entry)),
            _ => bad("protocol error: data for a file that was not requested"),
        }
    }

    fn data(&mut self, payload: Vec<u8>) -> io::Result<()> {
        let up = self.up;
        let (records, start) = decode_data(payload, up.features)?;
        let mut d = Decoder::new(&records[start..]);
        while !d.is_empty() {
            let id = u32::try_from(d.var().map_err(decode_err)?)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad DATA id"))?;
            let idx = u32::try_from(d.var().map_err(decode_err)?)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad DATA index"))?;
            let kind = d.byte().map_err(decode_err)?;
            match kind {
                rec::WHOLE => {
                    let attrs = protocol::get_file_attrs(&mut d, up.features)?;
                    let bytes = d.str().map_err(decode_err)?.to_vec();
                    let job = {
                        let (dir, entry) = self.entry(id, idx)?;
                        let mut meta = Meta::from_attrs(T_REG, &attrs, bytes.len() as u64);
                        meta.sum = up.opts.checksum.then(|| two_words(entry));
                        self.finish_job(dir, idx, entry, meta, |rel, key, meta, event| Job::Put {
                            rel,
                            key,
                            body: bytes,
                            meta,
                            event,
                        })
                    };
                    self.done(id, idx);
                    self.queue(job)?;
                }
                rec::CHUNK => {
                    if d.var().map_err(decode_err)? != 0 {
                        return bad("protocol error: unexpected chunk attempt");
                    }
                    let offset = d.var().map_err(decode_err)?;
                    let total = d.var().map_err(decode_err)?;
                    let bytes = d.str().map_err(decode_err)?;
                    self.chunk(id, idx, offset, total, bytes)?;
                }
                rec::END => {
                    if d.var().map_err(decode_err)? != 0 {
                        return bad("protocol error: unexpected chunk attempt");
                    }
                    let total = d.var().map_err(decode_err)?;
                    let status = d.byte().map_err(decode_err)?;
                    let attrs = protocol::get_file_attrs(&mut d, up.features)?;
                    self.end(id, idx, total, status, &attrs)?;
                }
                rec::FAIL => {
                    self.entry(id, idx)?;
                    if let Some(large) = self.large.remove(&(id, idx)) {
                        self.abandon(large)?;
                    }
                    self.done(id, idx);
                    up.partial.store(true, Ordering::Relaxed);
                }
                other => return bad(format!("protocol error: unexpected record {other} for an object store")),
            }
        }
        Ok(())
    }

    /// A finished file's job, with its event and key.
    fn finish_job(
        &self,
        dir: &UpDir,
        idx: u32,
        entry: &EntryMeta,
        meta: Meta,
        job: impl FnOnce(String, String, Meta, OutputEvent) -> Job,
    ) -> Job {
        let path = join(&dir.rel, &dir.names[idx as usize]);
        let code = file_code(self.up.opts, dir.before.get(&idx), &meta);
        let event = taken_event(&code, path.as_bytes(), &entry.output_source, T_REG, meta.size as i64, meta.size as i64);
        let key = self.single.clone().unwrap_or_else(|| self.up.listing.key(&path));
        job(path, key, meta, event)
    }

    fn done(&mut self, id: u32, idx: u32) {
        if let Some(Some(dir)) = self.dirs.get_mut(id as usize) {
            dir.needed.remove(&idx);
        }
    }

    fn chunk(&mut self, id: u32, idx: u32, offset: u64, total: u64, bytes: &[u8]) -> io::Result<()> {
        let up = self.up;
        if offset.checked_add(bytes.len() as u64).is_none_or(|end| end > total) {
            return bad("protocol error: chunk past the end of its file");
        }
        if !self.large.contains_key(&(id, idx)) {
            let (dir, _) = self.entry(id, idx)?;
            let part = PART.max(total.div_ceil(MAX_PARTS).div_ceil(1 << 20) << 20);
            let multi = (total > part).then(|| {
                let path = join(&dir.rel, &dir.names[idx as usize]);
                let key = self.single.clone().unwrap_or_else(|| up.listing.key(&path));
                // The metadata the source listed; END's, if they differ, go to the index.
                let mut meta = Meta::from_attrs(T_REG, &dir.entries[idx as usize].attrs, total);
                meta.sum = up.opts.checksum.then(|| two_words(&dir.entries[idx as usize]));
                Arc::new(Multi { key, rel: path, headers: meta.headers(), state: Mutex::new(MultiState::default()) })
            });
            self.large.insert((id, idx), Large { total, part, parts: HashMap::new(), multi, received: 0 });
        }
        let large = self.large.get_mut(&(id, idx)).unwrap();
        if large.total != total {
            return bad("protocol error: a file's size changed between its chunks");
        }
        large.received += bytes.len() as u64;
        let mut offset = offset;
        let mut bytes = bytes;
        let mut full = Vec::new();
        while !bytes.is_empty() {
            let number = offset / large.part;
            let within = offset - number * large.part;
            let length = large.part_len(number);
            let take = (length - within).min(bytes.len() as u64) as usize;
            let (buffer, filled) = large.parts.entry(number).or_insert_with(|| (vec![0; length as usize], 0));
            buffer[within as usize..within as usize + take].copy_from_slice(&bytes[..take]);
            *filled += take as u64;
            if *filled >= length && large.multi.is_some() {
                full.push(number);
            }
            offset += take as u64;
            bytes = &bytes[take..];
        }
        let ready: Vec<Job> = full
            .into_iter()
            .map(|number| {
                let (body, _) = large.parts.remove(&number).unwrap();
                let file = large.multi.clone().unwrap();
                file.state.lock().unwrap().outstanding += 1;
                Job::Part { file, number: number as u32 + 1, body }
            })
            .collect();
        for job in ready {
            self.queue(job)?;
        }
        Ok(())
    }

    fn end(&mut self, id: u32, idx: u32, total: u64, status: u8, attrs: &Attrs) -> io::Result<()> {
        let up = self.up;
        let Some(mut large) = self.large.remove(&(id, idx)) else {
            return bad("protocol error: END for a file without chunks");
        };
        let complete = status == 0
            && total == large.total
            && large.received == total
            && large.parts.iter().all(|(number, (_, filled))| *filled == large.part_len(*number));
        if !complete {
            // The sender said why; nothing of the file is kept.
            self.entry(id, idx)?;
            self.done(id, idx);
            up.partial.store(true, Ordering::Relaxed);
            return self.abandon(large);
        }
        let job = {
            let (dir, entry) = self.entry(id, idx)?;
            let mut meta = Meta::from_attrs(T_REG, attrs, total);
            meta.sum = up.opts.checksum.then(|| two_words(entry));
            match large.multi.clone() {
                None => {
                    let body = large.parts.remove(&0).map(|(body, _)| body).unwrap_or_default();
                    Some(self.finish_job(dir, idx, entry, meta, |rel, key, meta, event| Job::Put { rel, key, body, meta, event }))
                }
                Some(file) => {
                    let path = join(&dir.rel, &dir.names[idx as usize]);
                    let code = file_code(up.opts, dir.before.get(&idx), &meta);
                    let event = taken_event(&code, path.as_bytes(), &entry.output_source, T_REG, total as i64, total as i64);
                    let mut state = file.state.lock().unwrap();
                    state.finish = Some((meta, event));
                    (state.outstanding == 0).then(|| Job::Complete { file: file.clone() })
                }
            }
        };
        self.done(id, idx);
        if let Some(job) = job {
            self.queue(job)?;
        }
        Ok(())
    }

    fn abandon(&self, large: Large) -> io::Result<()> {
        if let Some(file) = large.multi {
            let abort = {
                let mut state = file.state.lock().unwrap();
                state.failed = true;
                state.outstanding == 0
            };
            // Otherwise the last part's worker finds it failed, and aborts it.
            if abort {
                self.queue(Job::Abort { file })?;
            } else {
                file.state.lock().unwrap().finish = Some((Meta::default(), OutputEvent::default()));
            }
        }
        Ok(())
    }
}

/// `--delete`: remove what the bucket has where the source listed a directory and the source
/// does not. True when `--max-delete` stopped it.
fn delete_extras(up: &Up, dirs: &[Option<UpDir>], sender_failed: bool) -> bool {
    let opts = up.opts;
    if sender_failed && !opts.ignore_errors {
        send_msg(&up.tx, msg_kind::ERROR, 0, "IO error encountered -- skipping file deletion".to_string());
        return false;
    }
    // Paths to remove, as (path, is a directory), deepest last.
    let mut doomed: BTreeSet<(String, bool)> = BTreeSet::new();
    for dir in dirs.iter().flatten().filter(|dir| !dir.nodelete) {
        let Some(children) = up.listing.children.get(&dir.rel) else {
            continue;
        };
        let source: HashMap<&str, u8> =
            dir.names.iter().zip(&dir.entries).map(|(name, entry)| (name.as_str(), entry.kind)).collect();
        for (name, &(object, directory)) in children {
            let path = join(&dir.rel, name);
            let kind = source.get(name.as_str()).copied();
            if object
                && kind.is_none_or(|kind| kind == T_DIR)
                && !opts.filters.protected(path.as_bytes(), false, opts.delete_excluded, false)
            {
                doomed.insert((path.clone(), false));
            }
            if directory
                && kind.is_none_or(|kind| kind != T_DIR)
                && !opts.filters.protected(path.as_bytes(), true, opts.delete_excluded, false)
            {
                doomed.insert((path.clone(), true));
                // Everything inside, unless a rule protects it (and so its directories).
                let inside = format!("{path}/");
                let mut kept: HashSet<String> = HashSet::new();
                let below: Vec<(String, bool)> = up
                    .listing
                    .objects
                    .keys()
                    .filter(|rel| rel.starts_with(&inside))
                    .map(|rel| (rel.clone(), false))
                    .chain(up.listing.dirs.iter().filter(|rel| rel.starts_with(&inside)).map(|rel| (rel.clone(), true)))
                    .collect();
                for (rel, is_dir) in &below {
                    if opts.filters.protected(rel.as_bytes(), *is_dir, opts.delete_excluded, true) {
                        let mut parent = parent_of(rel);
                        while parent.len() >= path.len() {
                            kept.insert(parent.to_string());
                            parent = parent_of(parent);
                        }
                    }
                }
                for (rel, is_dir) in below {
                    if !kept.contains(&rel) && !opts.filters.protected(rel.as_bytes(), is_dir, opts.delete_excluded, true) {
                        doomed.insert((rel, is_dir));
                    }
                }
                if kept.contains(&path) {
                    doomed.remove(&(path, true));
                }
            }
        }
    }
    if doomed.is_empty() {
        return false;
    }
    // Deepest first, and a directory after what is in it: reverse path order.
    let mut order: Vec<(String, bool)> = doomed.into_iter().collect();
    order.sort_by(|a, b| b.0.cmp(&a.0));
    // --max-delete=N% (UX-U6): of everything under the destination prefix, its root aside.
    if let Some(share) = opts.max_delete_share {
        let (gone, total) = (
            order.len() as u64,
            (up.listing.objects.len() + up.listing.dirs.iter().filter(|dir| !dir.is_empty()).count()) as u64,
        );
        if total > 0 && u128::from(gone) * 10_000 > u128::from(share) * u128::from(total) {
            let limit = crate::cli::share_text(share);
            let actual = crate::cli::share_over(gone, total, share);
            let what = if opts.dry_run { "would refuse" } else { "refusing" };
            let cause = if dirs.iter().flatten().any(|dir| dir.entries.iter().any(|entry| entry.kind != T_DIR)) {
                ""
            } else {
                "the source has no files (is it mounted?); "
            };
            let text = format!(
                "{cause}{what} to delete {gone} of {total} entries in the destination ({actual}), more than --max-delete={limit}"
            );
            send_msg(&up.tx, msg_kind::ERROR, 0, text);
            return true;
        }
    }
    let limit = opts.max_delete;
    let mut limited = false;
    if limit >= 0 && order.len() as i64 > limit {
        order.truncate(limit as usize);
        limited = true;
    }
    // The objects to delete: files and symlinks, and the markers of directories.
    let objects: Vec<(String, String)> = order
        .iter()
        .filter_map(|(rel, is_dir)| match is_dir {
            false if up.listing.objects.contains_key(rel) => Some((rel.clone(), up.listing.key(rel))),
            true if up.listing.markers.contains(rel) => Some((rel.clone(), up.listing.key(&format!("{rel}/")))),
            _ => None,
        })
        .collect();
    if !opts.dry_run {
        let failed = Mutex::new(HashSet::new());
        par_each(&objects, workers(opts) * 2, |(rel, key)| {
            if let Err(error) = up.client.delete(key) {
                up.error(error.to_string());
                failed.lock().unwrap().insert(rel.clone());
            }
        });
        let failed = failed.into_inner().unwrap();
        order.retain(|(rel, _)| !failed.contains(rel));
    }
    for (rel, is_dir) in &order {
        let kind = if *is_dir { file_type::DIR } else { file_type::NONE };
        up.emit(taken_event(b"*deleting  ", rel.as_bytes(), b"", kind, 0, 0));
        up.deleted.fetch_add(1, Ordering::Relaxed);
        if !opts.dry_run {
            up.changes.lock().unwrap().insert(rel.clone(), None);
        }
    }
    if limited {
        send_msg(&up.tx, msg_kind::ERROR, 0, format!("Deletions stopped due to --max-delete limit ({limit})"));
    }
    limited
}

/// Keep what this run knows of the tree in the index object, for the next run.
fn write_index(up: &Up, base: &str) {
    let changes = up.changes.lock().unwrap();
    let known = up.known.lock().unwrap();
    let mut index: BTreeMap<String, Meta> = BTreeMap::new();
    for rel in up.listing.objects.keys() {
        if let Some(meta) = known.get(rel).cloned().or_else(|| up.listing.trusted(rel)) {
            index.insert(rel.clone(), meta);
        }
    }
    for (rel, meta) in up.listing.index.iter().filter(|(_, meta)| meta.kind == T_DIR) {
        index.insert(rel.clone(), meta.clone());
    }
    for (rel, change) in changes.iter() {
        match change {
            Some(meta) => {
                index.insert(rel.clone(), meta.clone());
            }
            None => {
                index.remove(rel);
            }
        }
    }
    // Nothing to say, and nothing said before: no index to make.
    if index.is_empty() && up.listing.index.is_empty() {
        return;
    }
    if index == up.listing.index {
        return;
    }
    let key = format!("{base}{INDEX_NAME}");
    // A tree emptied by --delete leaves no index behind (the root's attributes alone do not count).
    let result = if index.keys().all(|rel| rel.is_empty()) {
        up.client.delete(&key)
    } else {
        up.client.put(&key, &encode_index(&index), &[]).map(drop)
    };
    if let Err(error) = result {
        send_msg(&up.tx, msg_kind::OUT, 0, format!("could not keep the index: {error}"));
    }
}

// ---------------------------------------------------------------------------------------
// Download: the store as the sender.
// ---------------------------------------------------------------------------------------

/// One entry of a listing the store sends.
struct Item {
    name: String,
    key: String,
    meta: Meta,
}

/// A listing the store sends: its DIR frame, and its entries for the NEEDs that answer it.
struct DownDir {
    /// The directory's path in the transfer.
    rel: String,
    flags: u8,
    attrs: Meta,
    frame: Vec<u8>,
    items: Vec<Item>,
}

/// The listings of a pull, and whether something it asked for by name is not there.
type Planned = (Vec<DownDir>, bool);

/// The store as the sender: list the bucket, send it as listings, and send what each NEED
/// asks for.
pub fn send<R: Read, W: Write + Send + 'static>(
    input: &mut R,
    output: W,
    opts: &Options,
    features: u64,
    url: &[u8],
    control: Arc<IoControl>,
) -> io::Result<i32> {
    let output = FrameOut::new(output, None, control);
    let keepalive = features & feature::IO_CONTROL != 0;
    let (location, keep) = match source(url, opts) {
        Ok(source) => source,
        Err(text) => return refuse(output, 1, text),
    };
    let client = match Client::connect(&location.bucket) {
        Ok(client) => client,
        Err(text) => return refuse(output, UNREACHABLE, format!("s3://{}: {text}", location.bucket)),
    };
    loop {
        let Some(frame) = protocol::read_checked(input, keepalive, features)? else {
            return Ok(12);
        };
        match frame.kind {
            frame_type::DEST => break,
            frame_type::MSG => {
                if let Some(code) = msg_code(&frame)? {
                    return Ok(code);
                }
            }
            frame_type::IDMAP | frame_type::JOURNAL => {}
            other => return bad(format!("protocol error: unexpected frame {other} before F_DEST")),
        }
    }
    let tx = output.tx();
    let (dirs, missing) = match plan(&client, &location, keep, opts, features, &tx) {
        Ok(Ok(planned)) => planned,
        Ok(Err((code, text))) => return refuse(output, code, text),
        Err(error) => return refuse(output, UNREACHABLE, error.to_string()),
    };
    let failed = AtomicBool::new(missing);
    let (tasks, queue) = mpsc::channel::<(u32, Vec<u32>)>();
    let queue = Mutex::new(queue);
    let code = std::thread::scope(|scope| -> io::Result<i32> {
        let dirs = &dirs;
        let tx = &tx;
        let walker = crate::context::spawn_scoped(scope, move || -> io::Result<()> {
            for dir in dirs {
                tx.send_bounded(frame_type::DIR, dir.frame.clone())?;
            }
            tx.send_bounded(frame_type::LIST_END, Vec::new())
        });
        let threads = workers(opts);
        let mut handles: Vec<_> = (0..threads)
            .map(|_| {
                let (queue, client, failed) = (&queue, &client, &failed);
                crate::context::spawn_scoped(scope, move || loop {
                    let task = queue.lock().unwrap().recv();
                    let Ok((id, indices)) = task else {
                        break;
                    };
                    let mut block = Vec::new();
                    for idx in indices {
                        let item = &dirs[id as usize].items[idx as usize];
                        let sent = send_file(client, tx, features, id, idx, item, &mut block);
                        if let Err(error) = sent {
                            failed.store(true, Ordering::Relaxed);
                            let mut record = Encoder::new();
                            record.var(id as u64).var(idx as u64).byte(rec::FAIL);
                            block.extend_from_slice(&record.bytes);
                            send_msg(tx, msg_kind::ERROR, 0, error.to_string());
                        }
                        if block.len() >= protocol::BLOCK_TARGET {
                            let _ = flush(tx, &mut block);
                        }
                    }
                    let _ = flush(tx, &mut block);
                })
            })
            .collect();
        let mut tasks = Some(tasks);
        let mut answered = 0usize;
        let mut answers = vec![false; dirs.len()];
        let result = loop {
            let frame = match protocol::read_checked(input, keepalive, features) {
                Ok(Some(frame)) => frame,
                Ok(None) => break Ok(12),
                Err(error) => break Err(error),
            };
            match frame.kind {
                frame_type::NEED => {
                    let parsed = parse_need(&frame.payload, dirs);
                    let (id, indices) = match parsed {
                        Ok(need) => need,
                        Err(error) => break Err(error),
                    };
                    if std::mem::replace(&mut answers[id as usize], true) {
                        break bad("protocol error: a second NEED for a directory");
                    }
                    answered += 1;
                    if let Some(tasks) = &tasks {
                        // Small files travel together, a large one alone.
                        let mut batch = Vec::new();
                        let mut bytes = 0;
                        for idx in indices {
                            let size = dirs[id as usize].items[idx as usize].meta.size;
                            if size > protocol::SMALL_MAX {
                                let _ = tasks.send((id, vec![idx]));
                                continue;
                            }
                            batch.push(idx);
                            bytes += size;
                            if batch.len() >= 64 || bytes >= 4 << 20 {
                                let _ = tasks.send((id, std::mem::take(&mut batch)));
                                bytes = 0;
                            }
                        }
                        if !batch.is_empty() {
                            let _ = tasks.send((id, batch));
                        }
                    }
                    if answered == dirs.len() && tasks.is_some() {
                        // Every listing is answered: once the workers are done, so is the data.
                        tasks = None;
                        for handle in handles.drain(..) {
                            let _ = handle.join();
                        }
                        let code = if failed.load(Ordering::Relaxed) { PARTIAL } else { 0 };
                        let mut end = Encoder::new();
                        end.var(code as u64);
                        if let Err(error) = tx.send_bounded(frame_type::DATA_END, end.bytes) {
                            break Err(error);
                        }
                    }
                }
                frame_type::DONE => {
                    let mut d = Decoder::new(&frame.payload);
                    break Ok(d.var().map(|code| i32::try_from(code).unwrap_or(PARTIAL)).unwrap_or(2));
                }
                frame_type::OUTPUT | frame_type::PROGRESS | frame_type::IDMAP => {}
                frame_type::MSG => match msg_code(&frame) {
                    Ok(Some(code)) => break Ok(code),
                    Ok(None) => {}
                    Err(error) => break Err(error),
                },
                other => break bad(format!("protocol error: unexpected frame {other} from receiver")),
            }
        };
        drop(tasks);
        tx.close();
        let _ = walker.join();
        result
    });
    let finished = output.finish();
    let code = code?;
    if code == 0 {
        finished?;
    }
    Ok(code)
}

fn parse_need(payload: &[u8], dirs: &[DownDir]) -> io::Result<(u32, Vec<u32>)> {
    let mut d = Decoder::new(payload);
    let id =
        u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad NEED id"))?;
    let dir =
        dirs.get(id as usize).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad NEED directory"))?;
    let count = d.var().map_err(decode_err)?;
    if count > dir.items.len() as u64 {
        return bad("protocol error: bad NEED count");
    }
    let mut indices = Vec::with_capacity(count as usize);
    let mut previous = 0u32;
    for i in 0..count {
        let difference = u32::try_from(d.var().map_err(decode_err)?)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad NEED index"))?;
        if i > 0 && difference == 0 {
            return bad("protocol error: bad NEED index");
        }
        previous =
            previous.checked_add(difference).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad NEED index"))?;
        match dir.items.get(previous as usize) {
            Some(item) if item.meta.kind == T_REG => indices.push(previous),
            _ => return bad("protocol error: bad NEED index"),
        }
    }
    if !d.is_empty() {
        return bad("protocol error: trailing NEED payload");
    }
    Ok((id, indices))
}

/// Records go out in DATA frames with their checksum and flags.
fn flush(tx: &FrameTx, block: &mut Vec<u8>) -> io::Result<()> {
    if block.is_empty() {
        return Ok(());
    }
    let mut payload = Vec::with_capacity(9 + block.len());
    payload.push(0);
    let checksum = xs_wire::algorithms::ChecksumSuite::from_features(FEATURES).frame;
    payload.extend_from_slice(&crate::ffi::checksum64(checksum, block, 0).to_le_bytes());
    payload.extend_from_slice(block);
    block.clear();
    tx.send_bounded(frame_type::DATA, payload)
}

fn send_file(
    client: &Client,
    tx: &FrameTx,
    features: u64,
    id: u32,
    idx: u32,
    item: &Item,
    block: &mut Vec<u8>,
) -> io::Result<()> {
    let size = item.meta.size;
    let attrs = item.meta.attrs();
    if size <= protocol::SMALL_MAX {
        let body = if size == 0 { Vec::new() } else { client.get_range(&item.key, &item.meta.etag, 0, size)? };
        if body.len() as u64 != size {
            return Err(io::Error::other(format!("s3://{}/{}: short read", client.bucket(), item.key)));
        }
        let mut record = Encoder { bytes: std::mem::take(block) };
        record.var(id as u64).var(idx as u64).byte(rec::WHOLE);
        protocol::put_file_attrs(&mut record, &attrs, features);
        record.str(&body);
        *block = record.bytes;
        return Ok(());
    }
    flush(tx, block)?;
    let mut offset = 0;
    while offset < size {
        let length = PART.min(size - offset);
        let body = client.get_range(&item.key, &item.meta.etag, offset, length)?;
        if body.len() as u64 != length {
            return Err(io::Error::other(format!("s3://{}/{}: short read", client.bucket(), item.key)));
        }
        for (at, slice) in body.chunks(protocol::BLOCK_TARGET).enumerate() {
            let mut record = Encoder::new();
            record.var(id as u64).var(idx as u64).byte(rec::CHUNK).var(0);
            record.var(offset + (at * protocol::BLOCK_TARGET) as u64).var(size).str(slice);
            block.extend_from_slice(&record.bytes);
            flush(tx, block)?;
        }
        offset += length;
    }
    let mut record = Encoder::new();
    record.var(id as u64).var(idx as u64).byte(rec::END).var(0).var(size).byte(0);
    protocol::put_file_attrs(&mut record, &attrs, features);
    block.extend_from_slice(&record.bytes);
    flush(tx, block)
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// A directory's metadata: the index's, or one made up from what is in it.
fn dir_meta(listing: &Listing, rel: &str, fallback: i64) -> Meta {
    if let Some(meta) = listing.index.get(rel).filter(|meta| meta.kind == T_DIR) {
        return meta.clone();
    }
    let (uid, gid) = crate::ffi::current_ids();
    let newest = listing
        .children
        .get(rel)
        .into_iter()
        .flatten()
        .filter_map(|(name, _)| listing.objects.get(&join(rel, name)).map(|object| object.modified))
        .max()
        .unwrap_or(fallback);
    Meta { kind: T_DIR, mode: 0o755, mtime: newest, uid, gid, ..Meta::default() }
}

/// What of a bucket's listing goes along.
#[derive(Default)]
struct Chosen {
    /// The entries of each directory on the way: whether each is a directory.
    entries: BTreeMap<String, BTreeMap<String, bool>>,
    /// Directories chosen with all that is in them, but for what the filters leave out.
    complete: HashSet<String>,
}

impl Chosen {
    /// Everything in `top`, and with `recursive` below it. The filters see `shown` of a path.
    fn below(&mut self, listing: &Listing, top: &str, recursive: bool, opts: &Options, shown: &dyn Fn(&str) -> String) {
        let mut walk = vec![top.to_string()];
        while let Some(dir) = walk.pop() {
            if !self.complete.insert(dir.clone()) {
                continue;
            }
            for (child, &(_, directory)) in listing.children.get(&dir).into_iter().flatten() {
                let rel = join(&dir, child);
                // An object and a directory of one name: the directory wins.
                if opts.filters.excluded(shown(&rel).as_bytes(), directory) {
                    continue;
                }
                if directory && recursive {
                    walk.push(rel);
                } else if directory && !opts.dir_requested {
                    continue;
                }
                self.entries.entry(dir.clone()).or_default().insert(child.clone(), directory);
            }
        }
    }

    /// `path` itself, in the directories on the way to it.
    fn add(&mut self, path: &str, directory: bool) {
        let (mut path, mut directory) = (path, directory);
        while !path.is_empty() {
            let parent = parent_of(path);
            let name = if parent.is_empty() { path } else { &path[parent.len() + 1..] };
            let entry = self.entries.entry(parent.to_string()).or_default().entry(name.to_string()).or_default();
            *entry |= directory;
            (path, directory) = (parent, true);
        }
    }

    /// The names given with `-R` or `--files-from`, and what is in those that are directories.
    /// Returns those that the bucket does not have.
    fn names(listing: &Listing, names: &[String], opts: &Options) -> (Chosen, Vec<String>) {
        let mut chosen = Chosen::default();
        let mut missing = Vec::new();
        for given in names {
            let contents = given.is_empty() || given.ends_with('/') || given.ends_with("/.") || given == ".";
            let path: Vec<&str> = given.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
            let path = path.join("/");
            // What --files-from names is not held to the filters.
            let named = |directory| !opts.files_from_set && !path.is_empty() && opts.filters.hides(path.as_bytes(), directory);
            if listing.dirs.contains(&path) && (!path.is_empty() || !listing.children.is_empty()) {
                if named(true) || !(opts.recursive || opts.dir_requested) {
                    continue;
                }
                chosen.add(&path, true);
                if opts.recursive || contents {
                    chosen.below(listing, &path, opts.recursive, opts, &str::to_string);
                }
            } else if listing.objects.contains_key(&path) {
                if !named(false) {
                    chosen.add(&path, false);
                }
            } else {
                missing.push(given.clone());
            }
        }
        (chosen, missing)
    }
}

/// The place a pull is from, and with `-R` how much of its prefix comes before the part to keep:
/// as with a path, `/./` says where that begins.
fn source(url: &[u8], opts: &Options) -> Result<(Location, usize), String> {
    let dot = url.windows(3).position(|part| part == b"/./").filter(|_| opts.relative && !opts.files_from_set);
    let Some(at) = dot else { return Location::parse(url).map(|location| (location, 0)) };
    let location = Location::parse(&[&url[..at + 1], &url[at + 3..]].concat())?;
    let keep = (at + 1).saturating_sub(b"s3://".len() + location.bucket.len() + 1);
    if location.prefix.is_char_boundary(keep) && url.len() - (at + 3) + keep == location.prefix.len() {
        Ok((location, keep))
    } else {
        Err(format!("{}: not a place that --relative can start from", String::from_utf8_lossy(url)))
    }
}

/// Where a pull starts, and the names it asks for there with `-R` or `--files-from`.
fn selection(location: &Location, keep: usize, opts: &Options) -> Result<Option<(String, Vec<String>)>, String> {
    let prefix = &location.prefix;
    if opts.files_from_set {
        let base = if prefix.is_empty() || prefix.ends_with('/') { prefix.clone() } else { format!("{prefix}/") };
        let mut names = Vec::with_capacity(opts.file_names.len());
        for name in &opts.file_names {
            let shown = String::from_utf8_lossy(name);
            let name = std::str::from_utf8(name).map_err(|_| format!("--files-from: \"{shown}\": object names are UTF-8"))?;
            if name.split('/').any(|part| part == "..") || name.trim_start_matches("./").contains("/./") {
                return Err(format!(
                    "--files-from: \"{shown}\": a name with \"..\" or \"/./\" does not work with an s3:// address"
                ));
            }
            names.push(name.trim_start_matches('/').to_string());
        }
        return Ok(Some((base, names)));
    }
    if !opts.relative {
        return Ok(None);
    }
    let (base, name) = prefix.split_at(keep);
    Ok(Some((base.to_string(), vec![name.to_string()])))
}

/// List the bucket and make the listings to send, in the order they go out (each after its
/// parent), and say whether a name asked for was missing. `Ok(Err)` is a reason to end with
/// its exit code.
fn plan(
    client: &Client,
    location: &Location,
    keep: usize,
    opts: &Options,
    features: u64,
    tx: &FrameTx,
) -> io::Result<Result<Planned, (i32, String)>> {
    let prefix = &location.prefix;
    let url = |key: &str| format!("s3://{}/{key}", location.bucket);
    let selected = match selection(location, keep, opts) {
        Ok(selected) => selected,
        Err(text) => return Ok(Err((1, text))),
    };
    // `s3://B/P/` sends P's contents; `s3://B/P` sends P itself, a directory or one object.
    let contents = selected.is_some() || prefix.is_empty() || prefix.ends_with('/');
    let base = match &selected {
        Some((base, _)) => base.clone(),
        None if contents => prefix.clone(),
        None => format!("{prefix}/"),
    };
    // -R names one place, below which everything else is.
    let within = match &selected {
        Some((_, names)) if !opts.files_from_set => names[0].trim_end_matches('/'),
        _ => "",
    };
    let listing = Listing::load(client, &base, within)?;
    let name = prefix.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
    // As rsync, the source itself is held against the rules.
    let nothing = || {
        let (flags, root) = (protocol::DF_NODELETE, dir_meta(&listing, "", now()));
        let frame = dir_frame(0, 0, 0, flags, "", &root, &[], 0, opts, features, &url(prefix));
        Ok(Ok((vec![DownDir { rel: String::new(), flags, attrs: root, frame, items: Vec::new() }], false)))
    };
    if !contents && listing.objects.is_empty() && listing.index.is_empty() {
        // One object, or nothing.
        let Some(head) = client.head(prefix)? else {
            return Ok(Err((PARTIAL, format!("{}: no such object or prefix", url(prefix)))));
        };
        if opts.filters.hides(name.as_bytes(), false) {
            return nothing();
        }
        let mut meta = Meta::from_head(&head);
        if meta.kind == T_LNK {
            if !opts.links {
                return Ok(Err((PARTIAL, format!("skipping non-regular file \"{name}\""))));
            }
            meta.link = client.get_range(prefix, &head.etag, 0, head.size)?;
        }
        let root = dir_meta(&listing, "", meta.mtime);
        let items = vec![Item { name, key: prefix.clone(), meta }];
        let flags = protocol::DF_NODELETE | protocol::DF_SINGLE;
        let frame = dir_frame(0, 0, 0, flags, "", &root, &items, 0, opts, features, &url(prefix));
        return Ok(Ok((vec![DownDir { rel: String::new(), flags, attrs: root, frame, items }], false)));
    }
    if !contents && opts.filters.hides(name.as_bytes(), true) {
        return nothing();
    }
    // Every entry the filters leave, from the top down; then the objects' metadata.
    let shown = |rel: &str| if contents { rel.to_string() } else { join(&name, rel) };
    let (chosen, missing) = match &selected {
        Some((_, names)) => Chosen::names(&listing, names, opts),
        None => {
            let mut chosen = Chosen::default();
            chosen.below(&listing, "", opts.recursive, opts, &shown);
            (chosen, Vec::new())
        }
    };
    for name in &missing {
        send_msg(tx, msg_kind::ERROR, 0, format!("{}: no such object or prefix", url(&format!("{base}{name}"))));
    }
    let objects = |(dir, entries): (&String, &BTreeMap<String, bool>)| {
        entries.iter().filter(|(_, &directory)| !directory).map(|(name, _)| join(dir, name)).collect::<Vec<_>>()
    };
    let included: Vec<String> = chosen.entries.iter().flat_map(objects).collect();
    let metas = resolve(client, &listing, &included, workers(opts) * 4)?;
    let fallback = now();
    let mut dirs = Vec::new();
    // (listing path, wire path, parent id + 1, index in the parent)
    let mut queue: std::collections::VecDeque<(String, String, u32, u32)> = std::collections::VecDeque::new();
    let mut skipped = Vec::new();
    if contents {
        queue.push_back((String::new(), String::new(), 0, 0));
    } else {
        // The root lists the named directory alone; its own listing comes next.
        let meta = dir_meta(&listing, "", fallback);
        let items = vec![Item { name: name.clone(), key: base.clone(), meta: meta.clone() }];
        let root = Meta { kind: T_DIR, mode: 0o755, mtime: meta.mtime, uid: meta.uid, gid: meta.gid, ..Meta::default() };
        let flags = protocol::DF_NODELETE;
        let frame = dir_frame(0, 0, 0, flags, "", &root, &items, 1, opts, features, &url(&base));
        dirs.push(DownDir { rel: String::new(), flags, attrs: root, frame, items });
        queue.push_back((String::new(), name.clone(), 1, 0));
    }
    while let Some((rel, wire, parent_plus1, pidx)) = queue.pop_front() {
        let id = dirs.len() as u32;
        let attrs = dir_meta(&listing, &rel, fallback);
        let mut items = Vec::new();
        for (child, &directory) in chosen.entries.get(&rel).into_iter().flatten() {
            let path = join(&rel, child);
            if directory {
                items.push(Item {
                    name: child.clone(),
                    key: listing.key(&format!("{path}/")),
                    meta: dir_meta(&listing, &path, attrs.mtime),
                });
            } else {
                let Some(meta) = metas.get(&path) else {
                    continue;
                };
                if meta.kind == T_LNK && !opts.links {
                    skipped.push(shown(&path));
                    continue;
                }
                items.push(Item { name: child.clone(), key: listing.key(&path), meta: meta.clone() });
            }
        }
        let children = if opts.recursive || selected.is_some() {
            items
                .iter()
                .enumerate()
                .filter(|(_, item)| item.meta.kind == T_DIR)
                .map(|(index, item)| (join(&rel, &item.name), join(&wire, &item.name), id + 1, index as u32))
                .collect()
        } else {
            Vec::new()
        };
        // One that is only on the way to a name is not listed in full, and the root is then not
        // a source itself.
        let whole = chosen.complete.contains(&rel);
        let alone = || chosen.entries.len() == 1 && items.len() == 1 && items[0].meta.kind != T_DIR && missing.is_empty();
        let flags = match (whole, rel.is_empty()) {
            (true, _) => protocol::DF_ATTRS,
            (false, false) => protocol::DF_ATTRS | protocol::DF_NODELETE,
            (false, true) if alone() => protocol::DF_NODELETE | protocol::DF_SINGLE,
            (false, true) => protocol::DF_NODELETE,
        };
        let frame = dir_frame(
            id,
            parent_plus1,
            pidx,
            flags,
            &wire,
            &attrs,
            &items,
            children.len() as u64,
            opts,
            features,
            &url(&listing.key(&rel)),
        );
        dirs.push(DownDir { rel: wire, flags, attrs, frame, items });
        queue.extend(children);
    }
    for path in skipped {
        send_msg(tx, msg_kind::OUT, 0, format!("skipping non-regular file \"{path}\""));
    }
    Ok(Ok((dirs, !missing.is_empty())))
}

/// `--list-only` of a bucket: what a pull would list, in rsync's order.
pub fn list<W: Write + Send + 'static>(
    output: W,
    opts: &Options,
    features: u64,
    url: &[u8],
    control: Arc<IoControl>,
) -> io::Result<i32> {
    // As for any listing, every type is shown, and directories without -r too.
    let opts = &Options { links: true, dir_requested: true, ..opts.clone() };
    let output = FrameOut::new(output, None, control);
    let (location, keep) = match source(url, opts) {
        Ok(source) => source,
        Err(text) => return refuse(output, 1, text),
    };
    let client = match Client::connect(&location.bucket) {
        Ok(client) => client,
        Err(text) => return refuse(output, UNREACHABLE, format!("s3://{}: {text}", location.bucket)),
    };
    let tx = output.tx();
    let (dirs, missing) = match plan(&client, &location, keep, opts, features, &tx) {
        Ok(Ok(planned)) => planned,
        Ok(Err((code, text))) => return refuse(output, code, text),
        Err(error) => return refuse(output, UNREACHABLE, error.to_string()),
    };
    let mut count = 0u64;
    let mut show = |rel: &str, meta: &Meta, key: &str| {
        count += 1;
        let item = crate::listing::Item {
            path: rel.as_bytes().to_vec(),
            kind: meta.kind,
            mode: meta.mode & 0o7777,
            size: meta.size as i64,
            mtime: meta.mtime,
            target: meta.link.clone(),
            source: format!("s3://{}/{key}", location.bucket).into_bytes(),
        };
        tx.send_bounded(frame_type::LIST_ENTRY, crate::listing::encode(&item, opts, features))
    };
    if dirs[0].flags & protocol::DF_ATTRS != 0 {
        show(".", &dirs[0].attrs, &location.prefix)?;
    }
    // Without -r, `s3://B/P` is P alone.
    let inside = opts.recursive || opts.relative || opts.files_from_set;
    let by_path: HashMap<&str, &DownDir> = dirs.iter().map(|dir| (dir.rel.as_str(), dir)).collect();
    // A directory's files, then each of its directories with what is in it.
    let mut stack = vec![(&dirs[0], 0)];
    while let Some((dir, next)) = stack.last_mut() {
        if *next == 0 {
            for item in dir.items.iter().filter(|item| item.meta.kind != T_DIR) {
                show(&join(&dir.rel, &item.name), &item.meta, &item.key)?;
            }
        }
        let at = dir.items.iter().skip(*next).position(|item| item.meta.kind == T_DIR);
        let Some(at) = at.map(|at| at + *next) else {
            stack.pop();
            continue;
        };
        *next = at + 1;
        let item = &dir.items[at];
        let rel = join(&dir.rel, &item.name);
        show(&rel, &item.meta, &item.key)?;
        if let Some(below) = by_path.get(rel.as_str()).filter(|_| inside) {
            stack.push((below, 0));
        }
    }
    let mut end = Encoder::new();
    let code = if missing { PARTIAL } else { 0 };
    end.var(code as u64).var(count);
    tx.send_bounded(frame_type::LIST_END, end.bytes)?;
    output.finish()?;
    Ok(code)
}

#[allow(clippy::too_many_arguments)]
fn dir_frame(
    id: u32,
    parent_plus1: u32,
    pidx: u32,
    flags: u8,
    rel: &str,
    attrs: &Meta,
    items: &[Item],
    children: u64,
    opts: &Options,
    features: u64,
    source: &str,
) -> Vec<u8> {
    let mut body = Encoder::new();
    body.str(rel.as_bytes());
    protocol::put_dir_attrs(&mut body, &attrs.attrs(), features);
    if features & feature::DIR_OUTPUT != 0 {
        body.var(0).str(source.as_bytes());
    }
    if features & feature::DIR_CHILDREN != 0 {
        body.var(children);
    }
    body.var(items.len() as u64);
    for item in items {
        let entry = EntryMeta {
            name: item.name.as_bytes().to_vec(),
            kind: item.meta.kind,
            attrs: item.meta.attrs(),
            size: item.meta.size as i64,
            link: item.meta.link.clone(),
            rdev: 0,
            output_source: Vec::new(),
            // Each has a listing of its own with -R and --files-from.
            selected: item.meta.kind == T_DIR,
            sum: item.meta.sum.map(|[low, high]| Box::new([low, high, 0, 0])),
        };
        crate::progress::seen_entry(&entry);
        // FEATURES carries no filter source, so the key is only the output's source path.
        let source = format!("s3://{}", item.key);
        protocol::put_entry(&mut body, &entry, source.as_bytes(), opts, features);
    }
    let mut frame = Encoder::new();
    frame.var(id as u64).var(parent_plus1 as u64).var(pidx as u64).byte(flags);
    frame.raw(&body.bytes);
    frame.bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_round_trips() {
        let mut entries = BTreeMap::new();
        entries.insert(
            "a/b".to_string(),
            Meta {
                kind: T_REG,
                mode: 0o640,
                mtime: -5,
                mtime_ns: 7,
                uid: 1000,
                gid: 100,
                size: 12,
                etag: "e".into(),
                link: Vec::new(),
                sum: Some([1, 2]),
            },
        );
        entries.insert("a".to_string(), Meta { kind: T_DIR, mode: 0o755, mtime: 9, ..Meta::default() });
        entries.insert("l".to_string(), Meta { kind: T_LNK, link: b"a/b".to_vec(), ..Meta::default() });
        assert_eq!(decode_index(&encode_index(&entries)).unwrap(), entries);
        assert!(decode_index(b"junk").is_none());
    }

    #[test]
    fn mtimes_read_as_rclone_writes_them() {
        assert_eq!(parse_mtime("1700000000.123456789"), Some((1_700_000_000, 123_456_789)));
        assert_eq!(parse_mtime("1700000000.5"), Some((1_700_000_000, 500_000_000)));
        assert_eq!(parse_mtime("1700000000"), Some((1_700_000_000, 0)));
        assert_eq!(parse_mtime("x"), None);
        let meta = Meta { kind: T_LNK, mode: 0o777, mtime: 3, mtime_ns: 4, uid: 1, gid: 2, sum: Some([5, 6]), ..Meta::default() };
        let head = Head {
            size: 0,
            etag: String::new(),
            modified: 0,
            meta: meta.headers().into_iter().map(|(name, value)| (name["x-amz-meta-".len()..].to_string(), value)).collect(),
        };
        assert_eq!(Meta::from_head(&head), meta);
    }

    #[test]
    fn a_listing_implies_its_directories() {
        let mut listing = Listing::default();
        listing.add("a/b/c", false);
        listing.add("a/d", false);
        listing.add_dir("e");
        assert!(listing.dirs.contains("a") && listing.dirs.contains("a/b") && listing.dirs.contains("e"));
        assert_eq!(listing.children[""].get("a"), Some(&(false, true)));
        assert_eq!(listing.children["a"].get("d"), Some(&(true, false)));
        assert!(!usable("a//b") && !usable("../a") && usable("a/b"));
    }
}

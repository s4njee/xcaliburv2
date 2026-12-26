//! What the fuzz targets in `xs/rs/fuzz` call. Built only with `--cfg fuzzing`.
//!
//! Every input starts with the same header: the negotiated features (a little-endian `u64`) and
//! a `u16` of options (see [`Setup::read`]). The rest is a stream of frames as they go on the
//! wire, or one payload. Checksums are made right before a stream is decoded, as a hostile peer
//! would send right ones and a fuzzer cannot find them.
//!
//! [`receiver`] and [`sender`] run a whole session in a temporary directory against a peer that
//! sends the input. Beside the destination is a directory the session must not touch.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use xs_wire::algorithms::ChecksumSuite;
use xs_wire::io_control::IoControl;
use xs_wire::{Decoder, Encoder, Frame, HEADER_LEN};

use crate::context::{self, Context};
use crate::protocol::{self, feature, frame_type, Options, T_BLK, T_DIR, T_REG};
use crate::transfer::{run_receiver, run_sender, DataOutputs};
use crate::{acls, delta, direct, ffi, xattr};

pub const HEADER: usize = 10;

/// Features a session can run with here: not those that need another connection, a second
/// host or a real filesystem's snapshots, nor the one that removes sources.
const SESSION: u64 = crate::SUPPORTED
    & !(feature::JOURNAL
        | feature::DEST_INDEX
        | feature::DIRECT_RELAY
        | feature::REMOVE_SOURCE
        | feature::LIST
        | feature::COPY_DEVICES
        | feature::WRITE_DEVICES);

/// The options in an input's header, by bit.
pub mod option {
    pub const PERMS: u16 = 1;
    pub const TIMES: u16 = 1 << 1;
    pub const OWNER: u16 = 1 << 2;
    pub const GROUP: u16 = 1 << 3;
    pub const PARTIAL: u16 = 1 << 4;
    pub const CHECKSUM: u16 = 1 << 5;
    pub const INPLACE: u16 = 1 << 6;
    pub const COMPRESS: u16 = 1 << 7;
    pub const DELAY_UPDATES: u16 = 1 << 8;
    pub const DRY_RUN: u16 = 1 << 9;
    pub const APPEND: u16 = 1 << 10;
    /// Sessions make links, and delete, only where `XS_FUZZ_CONTAINED` says that nothing
    /// outside the work directory can be written (`fuzz.sh`).
    pub const LINKS: u16 = 1 << 11;
    pub const DELETE: u16 = 1 << 12;
    pub const KEEP_DIRLINKS: u16 = 1 << 13;
}

struct Setup {
    features: u64,
    opts: Options,
}

impl Setup {
    fn read(input: &[u8]) -> Option<(Setup, &[u8])> {
        let (header, rest) = input.split_first_chunk::<HEADER>()?;
        let features = u64::from_le_bytes(header[..8].try_into().unwrap());
        let bits = u16::from_le_bytes(header[8..].try_into().unwrap());
        Some((Setup { features, opts: options(features, bits) }, rest))
    }
}

fn contained() -> bool {
    static CONTAINED: OnceLock<bool> = OnceLock::new();
    *CONTAINED.get_or_init(|| std::env::var_os("XS_FUZZ_CONTAINED").is_some())
}

fn options(features: u64, bits: u16) -> Options {
    let on = |bit: u16| bits & bit != 0;
    let has = |bit: u64| features & bit != 0;
    Options {
        recursive: true,
        // Names are looked up in the system's accounts, which is slow and differs by machine.
        numeric_ids: true,
        am_server: true,
        jobs: 1,
        perms: on(option::PERMS),
        times: on(option::TIMES),
        owner: on(option::OWNER),
        group: on(option::GROUP),
        partial: on(option::PARTIAL),
        checksum: on(option::CHECKSUM),
        inplace: on(option::INPLACE),
        compress: on(option::COMPRESS),
        delay_updates: on(option::DELAY_UPDATES),
        dry_run: on(option::DRY_RUN),
        append: u8::from(on(option::APPEND)),
        links: on(option::LINKS) && contained(),
        del: on(option::DELETE) && contained(),
        keep_dirlinks: on(option::KEEP_DIRLINKS) && contained(),
        hard_links: has(feature::HLINK),
        xattrs: u8::from(has(feature::XATTRS)),
        acls: has(acls::NATIVE_ACL),
        // The sort of ACL this system has.
        extended: crate::EXTENDED_SUPPORTED & (xs_wire::consts::extended::MAC_ACLS | xs_wire::consts::extended::DEDUP),
        sparse: has(feature::SPARSE),
        prune_empty: has(feature::PRUNE_EMPTY),
        atimes: u8::from(has(feature::ATIMES)),
        delta_seed: if has(feature::DELTA_SEED) { 1 } else { 0 },
        output_attrs: has(feature::OUTPUT),
        ..Options::default()
    }
}

/// Splits a stream into its whole frames and what is left of it.
fn split_frames(mut input: &[u8]) -> (Vec<Frame>, &[u8]) {
    let mut frames = Vec::new();
    while input.len() >= HEADER_LEN {
        let len = u32::from_le_bytes(input[..4].try_into().unwrap()) as usize;
        let Some(payload) = input[HEADER_LEN..].get(..len) else { break };
        frames.push(Frame::new(input[4], payload.to_vec()));
        input = &input[HEADER_LEN + len..];
    }
    (frames, input)
}

/// Makes the checksums in DATA and XATTR_END frames right.
struct Sealer {
    features: u64,
    values: HashMap<u64, Vec<u8>>,
}

impl Sealer {
    fn new(features: u64) -> Self {
        Self { features, values: HashMap::new() }
    }

    fn seal(&mut self, frame: &mut Frame) {
        let suite = ChecksumSuite::from_features(self.features);
        let mut d = Decoder::new(&frame.payload);
        match frame.kind {
            frame_type::DATA if frame.payload.len() >= 9 => {
                let body = &frame.payload[9..];
                let sum = if frame.payload[0] & 1 == 0 {
                    ffi::checksum64(suite.frame, body, 0)
                } else {
                    let mut raw = Vec::new();
                    if protocol::unpack_into(body, self.features, protocol::MAX_DATA_BODY, &mut raw).is_err() {
                        return;
                    }
                    ffi::checksum64(suite.frame, &raw, 0)
                };
                frame.payload[1..9].copy_from_slice(&sum.to_le_bytes());
            }
            frame_type::XATTR_CHUNK => {
                if let (Ok(id), Ok(_), Ok(bytes)) = (d.var(), d.var(), d.str()) {
                    self.values.entry(id).or_default().extend_from_slice(bytes);
                }
            }
            frame_type::XATTR_END => {
                let Ok(id) = d.var() else { return };
                let sum = ffi::checksum64(suite.xattr, self.values.get(&id).map_or(&[][..], Vec::as_slice), 0);
                let mut e = Encoder::new();
                e.var(id).raw(&sum.to_le_bytes());
                frame.payload = e.into_bytes();
            }
            _ => {}
        }
    }
}

/// A sender's frames, decoded without a session: listings, attributes, DATA.
pub fn stream(input: &[u8]) {
    let Some((setup, rest)) = Setup::read(input) else { return };
    let _run = quiet();
    let (frames, tail) = split_frames(rest);
    let mut wire = Vec::new();
    let mut sealer = Sealer::new(setup.features);
    for mut frame in frames {
        sealer.seal(&mut frame);
        wire.extend(frame.to_bytes());
    }
    wire.extend_from_slice(tail);
    let mut reader = wire.as_slice();
    let mut decoding = crate::transfer::fuzz::Decoding::new(&setup.opts, setup.features);
    while let Ok(Some(frame)) = protocol::read_checked(&mut reader, setup.features & feature::IO_CONTROL != 0, setup.features) {
        if decoding.frame(frame).is_err() {
            return;
        }
    }
}

/// HELLO, then the configuration frames a server reads after it.
pub fn configuration(input: &[u8]) {
    let Some((setup, rest)) = Setup::read(input) else { return };
    let _run = quiet();
    let (frames, _) = split_frames(rest);
    for frame in &frames {
        if frame.kind == frame_type::HELLO {
            let _ = crate::read_hello(&frame.payload);
        }
        if let Ok(config) = xs_wire::config::Config::decode(frame.kind, &frame.payload, setup.features) {
            let again = config.encode();
            assert_eq!(xs_wire::config::Config::decode(again.kind, &again.payload, setup.features).as_ref(), Ok(&config));
        }
        let _ = xs_wire::config::decode_files_end(&frame.payload);
    }
    // FILES_FROM can name a file for this end to read, so its frames are read by themselves.
    for role in [b'R', b'S'] {
        let mut options = setup.opts.clone();
        options.compress = true;
        options.del = true;
        let features = setup.features & !feature::FILES_FROM;
        let _ =
            crate::config::read_configuration(&mut &rest[..], &mut io::sink(), &mut options, features, role, &IoControl::new());
    }
    for from0 in [false, true] {
        let _ = crate::config::receive_files(&mut &rest[..], from0, true);
    }
}

/// Rules a client sends, matched against the last line of the input.
pub fn filters(input: &[u8]) {
    let mut lines: Vec<&[u8]> = input.split(|&byte| byte == b'\n').collect();
    let Some(path) = lines.pop() else { return };
    let mut filters = crate::filter::FilterList::default();
    for line in lines {
        if filters.add_filter(line).is_err() {
            return;
        }
    }
    filters.excluded(path, false);
    filters.excluded(path, true);
}

/// Single payloads. The byte after the header says which decoder reads the rest.
pub fn payload(input: &[u8]) {
    let Some((setup, rest)) = Setup::read(input) else { return };
    let Some((&which, bytes)) = rest.split_first() else { return };
    let Setup { features, opts } = setup;
    let _run = quiet();
    let mut d = Decoder::new(bytes);
    match which {
        0 => {
            if let Ok((id, idx, Some(signature))) = delta::decode_signature(bytes, features) {
                assert!(signature.valid());
                let again = delta::signature_reply(id, idx, Some(&signature), false, 0);
                let (id2, idx2, back) = delta::decode_signature(&again, features).unwrap();
                assert!((id, idx) == (id2, idx2) && back.unwrap().blocks.len() == signature.blocks.len());
            }
        }
        1 => {
            // Values in a stream of their own are `stream`'s part; these are inline.
            let features = features & !feature::XATTR_STREAM;
            if let Ok(set) = xattr::get_xattrs(&mut d, features, &mut xattr::Incoming::new()) {
                let mut e = Encoder::new();
                xattr::Streams::new().put_xattrs(&mut e, &set, features);
                let again = xattr::get_xattrs(&mut Decoder::new(&e.bytes), features, &mut xattr::Incoming::new()).unwrap();
                assert!(set.values == again.values && set.complete == again.complete);
            }
        }
        2 => {
            for kind in [T_REG, T_DIR] {
                if let Ok(set) = acls::get_acls(&mut d.clone(), kind, &opts) {
                    let mut e = Encoder::new();
                    acls::put_acls(&mut e, &set, &opts);
                    assert_eq!(acls::get_acls(&mut Decoder::new(&e.bytes), kind, &opts).unwrap(), set);
                }
            }
        }
        3 => {
            if let Some(item) = crate::listing::decode(bytes, &Options::default(), features) {
                assert!(crate::listing::path_valid(&item.path) && (T_REG..=T_BLK).contains(&item.kind));
            }
        }
        4 => {
            let _ = direct::decode_request(bytes);
            let _ = direct::Offer::parse(bytes);
        }
        5 => {
            // The machine is not this one, so nothing is looked for on it.
            let _ = crate::source_guard::SourceGuard::from_payload(bytes, &[]);
        }
        6 => crate::transfer::fuzz::dest_index(bytes),
        7 => crate::transfer::fuzz::bucket_index(bytes),
        8 => {
            let _ = crate::journal::Mark::parse(bytes);
            let _ = crate::watch::Batch::decode(bytes);
        }
        _ => {}
    }
}

/// A run whose messages go nowhere.
fn quiet() -> impl Drop {
    context::enter(Arc::new(Context::new(Some(Arc::new(|_| {})), true)))
}

/// A run that says what went wrong, for a seed that should have been a good transfer.
fn spoken() -> impl Drop {
    context::enter(Arc::new(Context::new(Some(Arc::new(|message| std::eprintln!("{message:?}"))), true)))
}

/// Where the sessions work: `XS_FUZZ_WORK`, or a new temporary directory. The records a
/// receiver keeps between runs go there too, not in the user's cache.
fn work() -> &'static Path {
    static WORK: OnceLock<PathBuf> = OnceLock::new();
    WORK.get_or_init(|| {
        let base = std::env::var_os("XS_FUZZ_WORK").map_or_else(std::env::temp_dir, PathBuf::from);
        let dir = tempfile::Builder::new().prefix("xs-fuzz-").tempdir_in(base).unwrap().keep().canonicalize().unwrap();
        std::env::set_var("XDG_CACHE_HOME", dir.join("cache"));
        dir
    })
}

/// 20 KB that a delta can match and a compressor can shrink.
fn old_contents() -> Vec<u8> {
    (0..20_000u32).map(|n| (n / 7 % 251) as u8).collect()
}

/// A destination with a few files in it, and `outside` beside it.
fn make_destination(root: &Path) {
    let dest = root.join("dest");
    fs::create_dir_all(dest.join("sub")).unwrap();
    fs::write(dest.join("old"), old_contents()).unwrap();
    fs::write(dest.join("same"), b"same").unwrap();
    fs::write(dest.join("sub/gone"), b"not in the source").unwrap();
    let outside = root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("canary"), b"canary").unwrap();
}

fn make_source(root: &Path) {
    let source = root.join("source");
    fs::create_dir_all(source.join("sub/deep")).unwrap();
    let mut changed = old_contents();
    changed.splice(9_000..9_010, *b"a change in the middle");
    fs::write(source.join("old"), changed).unwrap();
    fs::write(source.join("same"), b"same").unwrap();
    fs::write(source.join("new"), b"new").unwrap();
    fs::write(source.join("empty"), b"").unwrap();
    fs::write(source.join("sub/file"), vec![b'x'; 5000]).unwrap();
    fs::hard_link(source.join("new"), source.join("sub/deep/linked")).unwrap();
    let _ = std::os::unix::fs::symlink("../outside", source.join("link"));
    let _ = std::os::unix::fs::symlink("same", source.join("sub/inner"));
}

/// Whether what a session must not touch is as it was made.
fn assert_untouched(root: &Path) {
    let names: Vec<_> = fs::read_dir(root.join("outside")).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(names, ["canary"], "the session wrote outside the destination");
    assert_eq!(fs::read(root.join("outside/canary")).unwrap(), b"canary", "the session wrote outside the destination");
    let mut names: Vec<_> = fs::read_dir(root).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    names.sort();
    assert_eq!(names, ["dest", "outside"], "the session wrote beside the destination");
}

/// How many frames of one kind the tested end has sent, so that the peer can answer as a real
/// one does: DATA follows the NEED that asked for it.
#[derive(Default)]
struct Sent {
    counts: Mutex<(HashMap<u8, usize>, bool)>,
    changed: Condvar,
}

impl Sent {
    fn wait_for(&self, kind: u8, count: usize) {
        let counts = self.counts.lock().unwrap();
        let _ = self
            .changed
            .wait_timeout_while(counts, Duration::from_millis(20), |(kinds, closed)| {
                !*closed && kinds.get(&kind).copied().unwrap_or(0) < count
            })
            .unwrap();
    }
}

/// The tested end's output: only its frames' kinds are kept.
struct Watched {
    sent: Arc<Sent>,
    pending: Vec<u8>,
}

impl Write for Watched {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(bytes);
        let (frames, rest) = split_frames(&self.pending);
        let used = self.pending.len() - rest.len();
        self.pending.drain(..used);
        if !frames.is_empty() {
            let mut counts = self.sent.counts.lock().unwrap();
            for frame in frames {
                *counts.0.entry(frame.kind).or_default() += 1;
            }
            self.sent.changed.notify_all();
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.sent.counts.lock().unwrap().1 = true;
        self.sent.changed.notify_all();
    }
}

/// The hostile peer: its frames, each held back until what it answers has been sent.
struct Peer {
    frames: std::vec::IntoIter<(Vec<u8>, Option<(u8, usize)>)>,
    current: Vec<u8>,
    at: usize,
    sent: Arc<Sent>,
}

impl Read for Peer {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.at == self.current.len() {
            let Some((bytes, after)) = self.frames.next() else { return Ok(0) };
            if let Some((kind, count)) = after {
                self.sent.wait_for(kind, count);
            }
            (self.current, self.at) = (bytes, 0);
        }
        let len = buffer.len().min(self.current.len() - self.at);
        buffer[..len].copy_from_slice(&self.current[self.at..self.at + len]);
        self.at += len;
        Ok(len)
    }
}

/// Waits, when dropped, for the threads that a session started. `std::thread::scope` returns when
/// their work is done, before the system has ended them. LeakSanitizer finds what a live thread
/// holds by the thread's number, and after about four million threads Linux gives numbers out
/// again: it then looked at an older thread and called the new one's memory a leak.
struct ThreadsEnd(usize);

fn threads() -> usize {
    // Only Linux needs this: LeakSanitizer does not run on a Mac. The kernel's own count, as a
    // listing of /proc/self/task can miss threads while others end.
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    status.lines().find_map(|line| line.strip_prefix("Threads:")?.trim().parse().ok()).unwrap_or(0)
}

fn threads_end() -> ThreadsEnd {
    ThreadsEnd(threads())
}

impl Drop for ThreadsEnd {
    fn drop(&mut self) {
        let start = Instant::now();
        while threads() > self.0 && start.elapsed() < Duration::from_secs(1) {
            std::thread::yield_now();
        }
    }
}

/// A receiver in a new destination, against a sender that sends the input.
pub fn receiver(input: &[u8]) {
    let Some((mut setup, rest)) = Setup::read(input) else { return };
    setup.features &= SESSION;
    setup.opts = options(setup.features, u16::from_le_bytes(input[8..HEADER].try_into().unwrap()));
    let root = tempfile::tempdir_in(work()).unwrap();
    make_destination(root.path());
    let _threads = threads_end();
    let _run = quiet();
    let (frames, tail) = split_frames(rest);
    let mut sealer = Sealer::new(setup.features);
    let mut listings = 0;
    let mut stream = Vec::new();
    for mut frame in frames {
        sealer.seal(&mut frame);
        let after = (matches!(frame.kind, frame_type::DATA | frame_type::DELTA_REQUEST) && !setup.opts.dry_run)
            .then_some((frame_type::NEED, listings));
        listings += usize::from(frame.kind == frame_type::DIR);
        stream.push((frame.to_bytes(), after));
    }
    stream.push((tail.to_vec(), None));
    let sent = Arc::new(Sent::default());
    let mut peer = Peer { frames: stream.into_iter(), current: Vec::new(), at: 0, sent: sent.clone() };
    let _ = run_receiver(
        &mut peer,
        Watched { sent, pending: Vec::new() },
        &setup.opts,
        setup.features,
        root.path().join("dest").as_os_str().as_bytes(),
        Arc::new(IoControl::new()),
        None,
        Vec::new(),
    );
    assert_untouched(root.path());
}

/// The destination identity a receiver sends first; one with no machine matches nothing.
fn unknown_destination() -> Vec<u8> {
    let mut e = Encoder::new();
    e.str("").str("/").var(0).var(0);
    Frame::new(frame_type::DEST, e.into_bytes()).to_bytes()
}

/// A sender of a small tree, against a receiver that sends the input.
pub fn sender(input: &[u8]) {
    static SOURCE: OnceLock<PathBuf> = OnceLock::new();
    let source = SOURCE.get_or_init(|| {
        make_source(work());
        // The trailing slash sends its contents.
        work().join("source/")
    });
    let Some((mut setup, rest)) = Setup::read(input) else { return };
    setup.features &= SESSION;
    setup.opts = options(setup.features, u16::from_le_bytes(input[8..HEADER].try_into().unwrap()));
    let _threads = threads_end();
    let _run = quiet();
    let (frames, tail) = split_frames(rest);
    let mut stream = vec![(unknown_destination(), None)];
    let mut requests = 0;
    for frame in frames.iter().filter(|frame| frame.kind != frame_type::DEST) {
        let after = match frame.kind {
            // Every listing has been sent, so any of them can be asked about.
            frame_type::NEED => Some((frame_type::LIST_END, 1)),
            frame_type::DELTA_SIGNATURE => {
                requests += 1;
                Some((frame_type::DELTA_REQUEST, requests))
            }
            frame_type::DONE => Some((frame_type::DATA_END, 1)),
            _ => None,
        };
        stream.push((frame.to_bytes(), after));
    }
    stream.push((tail.to_vec(), None));
    let sent = Arc::new(Sent::default());
    let mut peer = Peer { frames: stream.into_iter(), current: Vec::new(), at: 0, sent: sent.clone() };
    let _ = run_sender(
        &mut peer,
        Watched { sent, pending: Vec::new() },
        &setup.opts,
        setup.features,
        &[source.as_os_str().to_owned()],
        Arc::new(IoControl::new()),
        None,
        DataOutputs { writers: Vec::new(), limit: None },
    );
}

/// Copies what is read, so that a real transfer can be kept as a seed.
struct Tee<R> {
    inner: R,
    copy: Arc<Mutex<Vec<u8>>>,
}

impl<R: Read> Read for Tee<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let len = self.inner.read(buffer)?;
        self.copy.lock().unwrap().extend_from_slice(&buffer[..len]);
        Ok(len)
    }
}

/// Runs a real transfer and returns its code, what the sender sent and what the receiver sent,
/// each as an input with the header in front.
pub fn record(features: u64, bits: u16) -> (i32, Vec<u8>, Vec<u8>) {
    let features = features & SESSION;
    let opts = options(features, bits);
    let root = tempfile::tempdir_in(work()).unwrap();
    make_destination(root.path());
    make_source(root.path());
    let (client, server) = UnixStream::pair().unwrap();
    let (from_sender, from_receiver) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    let code = std::thread::scope(|scope| {
        let received = scope.spawn(|| {
            let _run = spoken();
            let dest = root.path().join("dest");
            let mut input = BufReader::new(Tee { inner: server.try_clone().unwrap(), copy: from_sender.clone() });
            run_receiver(
                &mut input,
                server,
                &opts,
                features,
                dest.as_os_str().as_bytes(),
                Arc::new(IoControl::new()),
                None,
                Vec::new(),
            )
        });
        let _run = spoken();
        let source: OsString = root.path().join("source/").into();
        let mut input = BufReader::new(Tee { inner: client.try_clone().unwrap(), copy: from_receiver.clone() });
        let outputs = DataOutputs { writers: Vec::new(), limit: None };
        let sent = run_sender(&mut input, client, &opts, features, &[source], Arc::new(IoControl::new()), None, outputs);
        received.join().unwrap().unwrap().max(sent.unwrap())
    });
    let input = |stream: &Mutex<Vec<u8>>| {
        let mut out = header(features, bits);
        out.extend_from_slice(&stream.lock().unwrap());
        out
    };
    (code, input(&from_sender), input(&from_receiver))
}

pub fn header(features: u64, bits: u16) -> Vec<u8> {
    let mut out = features.to_le_bytes().to_vec();
    out.extend_from_slice(&bits.to_le_bytes());
    out
}

/// Every feature a session can have.
pub fn session_features() -> u64 {
    SESSION
}

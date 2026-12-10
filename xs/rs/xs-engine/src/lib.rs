//! xs-rs: a Linux client and server that speak the C++ xs version 4 stream.
//! The MVP carries regular files, directories, symlinks and FIFOs with modes
//! and nanosecond mtimes; unchanged files are compared on size and whole seconds.

/// Every message the engine prints on stderr: to a library run's sink (`api`), else to stderr as
/// std's `eprintln!` does. Defined before the modules, so that it is the `eprintln!` they see.
macro_rules! eprintln {
    ($($arg:tt)*) => {
        $crate::progress::stderr_line(&::std::format!($($arg)*))
    };
}

pub mod api;
mod context;
mod acls;
mod buffers;
mod ciphers;
mod cli;
mod compression;
mod config;
mod delta;
mod device;
mod direct;
mod errors;
mod fallback;
mod ffi;
mod filter;
mod idmap;
mod journal;
mod listing;
mod logfile;
mod output;
mod parallel;
mod perms;
mod progress;
mod protocol;
mod registry;
mod relay;
mod resume;
mod s3;
mod scan;
mod remote;
mod signals;
mod sparse;
mod transfer;
mod transport;
mod watch;
mod xattr;

use std::ffi::{OsStr, OsString};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;

use xs_wire::config::Config;
use xs_wire::io_control::{ActivityReader, IoControl, Watchdog};
use xs_wire::{Decoder, Encoder, Frame};

use crate::config::read_configuration;
use crate::protocol::{feature, frame_type, msg_kind, Options};
use crate::transfer::{run_receiver, run_sender, DataIn, DataOut};

/// Data streams (`feature::DATA_STREAMS`) beside the protocol stream, for a transport that carries
/// several (xs-helper over iroh). A server gets them from the transport that started it:
/// XS_DATA_OUT_FDS lists descriptors to send DATA on, XS_DATA_IN_FDS ones to receive it from. A client
/// asks for N of each with XS_DATA_STREAMS=N; it makes the pipes and hands its remote shell the far
/// ends as XS_HELPER_SEND_FDS (what the shell reads and sends) and XS_HELPER_RECV_FDS (what it fills).
#[derive(Default)]
pub(crate) struct DataStreams {
    out: Vec<std::fs::File>,
    input: Vec<std::fs::File>,
    /// A client's far ends, for its remote shell; closed here once the shell has them.
    peer_send: Vec<std::fs::File>,
    peer_recv: Vec<std::fs::File>,
}

/// This run's data streams (`context::Context::data_streams`).
fn run_data_streams<R>(f: impl FnOnce(&mut Option<DataStreams>) -> R) -> R {
    context::with(|context| f(&mut context.data_streams.lock().unwrap()))
}

impl DataStreams {
    fn available() -> bool {
        run_data_streams(|streams| streams.as_ref().is_some_and(|d| !d.out.is_empty() && d.out.len() == d.input.len()))
    }

    /// What this end uses, taken once: the sender's data outputs and the receiver's data inputs.
    fn take() -> DataStreams {
        run_data_streams(|streams| streams.take().unwrap_or_default())
    }

    fn inherited() {
        use std::os::unix::io::FromRawFd;
        let list = |name: &str| -> Vec<std::fs::File> {
            std::env::var(name)
                .ok()
                .map(|value| {
                    value
                        .split(',')
                        .filter_map(|fd| fd.trim().parse::<i32>().ok())
                        // SAFETY: the transport that started this process opened these for it alone.
                        .map(|fd| unsafe { std::fs::File::from_raw_fd(fd) })
                        .collect()
                })
                .unwrap_or_default()
        };
        let streams = DataStreams { out: list("XS_DATA_OUT_FDS"), input: list("XS_DATA_IN_FDS"), ..Default::default() };
        if !streams.out.is_empty() || !streams.input.is_empty() {
            run_data_streams(|slot| *slot = Some(streams));
        }
    }

    /// A client's pipes for XS_DATA_STREAMS=N, made before its hello advertises them.
    fn for_client() -> io::Result<()> {
        let Some(count) = std::env::var("XS_DATA_STREAMS").ok().and_then(|n| n.parse::<usize>().ok()).filter(|&n| n > 0) else {
            return Ok(());
        };
        let mut streams = DataStreams::default();
        for _ in 0..count.min(64) {
            let (read, write) = ffi::make_pipe()?;
            streams.out.push(write);
            streams.peer_send.push(read);
            let (read, write) = ffi::make_pipe()?;
            streams.input.push(read);
            streams.peer_recv.push(write);
        }
        run_data_streams(|slot| *slot = Some(streams));
        Ok(())
    }

    /// The remote shell's environment and inherited descriptors, set on its command before spawn.
    fn hand_to(command: &mut Command) -> io::Result<()> {
        use std::os::unix::io::AsRawFd;
        run_data_streams(|streams| {
            let Some(streams) = streams.as_ref() else {
                return Ok(());
            };
            let join = |files: &[std::fs::File]| -> io::Result<String> {
                let mut fds = Vec::new();
                for file in files {
                    ffi::inheritable(file.as_raw_fd(), true)?;
                    fds.push(file.as_raw_fd().to_string());
                }
                Ok(fds.join(","))
            };
            command.env("XS_HELPER_SEND_FDS", join(&streams.peer_send)?);
            command.env("XS_HELPER_RECV_FDS", join(&streams.peer_recv)?);
            Ok(())
        })
    }

    /// After the shell started: its ends are its own now.
    fn close_peer_ends() {
        run_data_streams(|streams| {
            if let Some(streams) = streams.as_mut() {
                streams.peer_send.clear();
                streams.peer_recv.clear();
            }
        });
    }
}

const VERSION: u64 = 4;
const MAGIC: &[u8; 6] = b"XSYNC\x01";
const SUPPORTED: u64 = feature::CORE
    | feature::ZSTD
    | feature::IDMAP
    | feature::IO_CONTROL
    | feature::DIR_CHILDREN
    | feature::COMPRESS_POLICY
    | feature::CHOWN
    | feature::OUTPUT
    | feature::DIR_OUTPUT
    | feature::HLINK
    | feature::RESUME
    | feature::DELTA
    | feature::FILTERS
    | feature::MERGE_FILTERS
    | feature::CVS_FILTERS
    | feature::RELATIVE
    | feature::FILES_FROM
    | feature::XATTRS
    | feature::XATTR_STREAM
    | feature::ACL_POSIX
    | feature::PROGRESS_ACK
    | feature::DELETE_AFTER
    | feature::EXECUTABILITY
    | feature::ATIMES
    | feature::OPEN_NOATIME
    | feature::SPARSE
    | feature::FSYNC
    | feature::PREALLOCATE
    | feature::LIST
    | feature::DRY_RUN
    | feature::ALL_TYPES
    | feature::COPY_DEVICES
    | feature::WRITE_DEVICES
    | feature::JOURNAL
    | feature::DEST_INDEX
    | feature::DIRECT_RELAY
    | feature::TOTALS;

/// What a client advertises: the compression policy frame exists only with `-z`,
/// the ownership override only with `--chown`, output only when the caller asked
/// for file events, and progress acknowledgments only for a pushing `--progress` or a
/// pushing dry run whose summary needs the receiver's totals (`remote.cpp:2987`).
fn client_advertised(options: &Options, verbose: i64, role: u8) -> u64 {
    let mut features = SUPPORTED | ciphers::feature_bit();
    if DataStreams::available() {
        features |= feature::DATA_STREAMS;
    }
    if options.direct {
        features |= feature::DIRECT_TCP;
    }
    // Asked only by a client copying between two hosts (relay.rs), of the receiving one.
    features &= !(feature::DIRECT_RELAY | feature::TOTALS);
    if !options.compress {
        features &= !feature::COMPRESS_POLICY;
    }
    if !options.ownership.requested() {
        features &= !feature::CHOWN;
    }
    if !options.output_enabled(verbose) {
        features &= !(feature::OUTPUT | feature::DIR_OUTPUT);
    }
    if !options.hard_links {
        features &= !feature::HLINK;
    }
    if options.whole_file {
        features &= !(feature::RESUME | feature::DELTA);
    }
    if !options.filters.needs_extended() {
        features &= !feature::FILTERS;
    }
    if !options.filters.has_merges() {
        features &= !feature::MERGE_FILTERS;
    }
    if !options.filters.has_merges() && !options.filters.has_cvs() {
        features &= !feature::CVS_FILTERS;
    }
    if !options.relative {
        features &= !feature::RELATIVE;
    }
    if !options.files_from_set {
        features &= !feature::FILES_FROM;
    }
    if options.xattrs == 0 {
        features &= !(feature::XATTRS | feature::XATTR_STREAM);
    }
    if !options.acls {
        features &= !(feature::ACL_POSIX | feature::ACL_DARWIN | feature::ACL_UUID);
    }
    if role != b'R' || !(options.progress || (options.dry_run && verbose >= 0)) {
        features &= !feature::PROGRESS_ACK;
    }
    if !options.dry_run {
        features &= !feature::DRY_RUN;
    }
    if !(options.del && options.delete_after) {
        features &= !feature::DELETE_AFTER;
    }
    if !options.executability || options.perms {
        features &= !feature::EXECUTABILITY;
    }
    if options.atimes == 0 {
        features &= !feature::ATIMES;
    }
    if !options.open_noatime {
        features &= !feature::OPEN_NOATIME;
    }
    // The receiver's layout: asked of a receiving peer only. A pulling client writes itself.
    if !options.sparse || role != b'R' {
        features &= !feature::SPARSE;
    }
    if !options.fsync || role != b'R' {
        features &= !feature::FSYNC;
    }
    if !options.preallocate || role != b'R' {
        features &= !feature::PREALLOCATE;
    }
    // Device options are asked of the side they change: the sender reads devices, the
    // receiver writes into them.
    if !options.copy_devices || role != b'S' {
        features &= !feature::COPY_DEVICES;
    }
    if !options.write_devices || role != b'R' {
        features &= !feature::WRITE_DEVICES;
    }
    // The journal is the sender's question to a receiving peer: a local copy or a push.
    if !options.journal || role != b'R' {
        features &= !feature::JOURNAL;
    }
    // A pulling client keeps its own index; a receiving peer is asked to keep one.
    if !options.dest_index || role != b'R' {
        features &= !feature::DEST_INDEX;
    }
    // A listing asks for nothing that writes or describes metadata beyond the listing.
    if options.list_only {
        features &= LISTING_FEATURES;
    } else {
        features &= !feature::LIST;
    }
    features
}

/// What an `s3://` address may be part of: a push of local sources into it, or a pull of
/// it alone into a local directory.
fn object_store_usage(cli: &cli::Cli, specs: &[cli::RemoteSpec]) -> Result<(), String> {
    let objects: Vec<bool> = cli.paths.iter().map(|path| cli::object_url(path)).collect();
    let last = objects.len() - 1;
    if cli.options.list_only {
        return Err("listing an s3:// address is not supported yet".into());
    }
    let others_local = specs.iter().zip(&objects).all(|(spec, &object)| object || !spec.remote);
    if !others_local {
        return Err("an s3:// address can be copied to or from local paths only".into());
    }
    if objects[last] {
        if objects[..last].iter().any(|&object| object) {
            return Err("copying from one s3:// address to another is not supported".into());
        }
    } else if last != 1 || !objects[0] {
        return Err("copy from one s3:// address at a time: xs-rs s3://BUCKET/PREFIX/ DEST".into());
    }
    if cli.options.relative || cli.options.files_from_set {
        return Err("--relative and --files-from do not work with an s3:// address yet".into());
    }
    if cli.watch || cli.watch_child {
        return Err("--watch does not work with an s3:// address yet".into());
    }
    if cli.options.journal {
        // The journal's mark is kept by the receiver, which a bucket cannot do yet.
        return Err("--journal does not work with an s3:// address yet".into());
    }
    Ok(())
}

/// `--journal` asks the source's filesystem what changed, so it runs where the source is,
/// on one source directory whose contents are the destination's.
fn journal_usage(cli: &cli::Cli, push: bool) -> Result<(), String> {
    if !push {
        return Err("--journal runs on the source's host: run it there, as a local copy or a push".into());
    }
    if !cli.options.recursive {
        return Err("--journal needs -r (or -a)".into());
    }
    if cli.options.relative || cli.options.files_from_set {
        return Err("--journal does not work with --relative or --files-from".into());
    }
    let sources = &cli.paths[..cli.paths.len().saturating_sub(1)];
    if sources.len() != 1 || !sources[0].as_bytes().ends_with(b"/") {
        return Err("--journal needs exactly one source directory, ending in '/' (SRC/ DEST)".into());
    }
    Ok(())
}

/// What a listing client may negotiate (`remote.cpp:2991`).
const LISTING_FEATURES: u64 = feature::CORE
    | feature::ZSTD
    | feature::LIST
    | feature::IO_CONTROL
    | feature::FILTERS
    | feature::MERGE_FILTERS
    | feature::CVS_FILTERS
    | feature::PRUNE_EMPTY
    | feature::RELATIVE
    | feature::FILES_FROM;

/// The first attribute option the client asked for that the negotiated set lacks.
fn missing_attribute_feature(options: &Options, features: u64, role: u8) -> Option<&'static str> {
    if options.executability && !options.perms && features & feature::EXECUTABILITY == 0 {
        Some("--executability")
    } else if options.atimes > 0 && features & feature::ATIMES == 0 {
        Some("--atimes")
    } else if options.open_noatime && features & feature::OPEN_NOATIME == 0 {
        Some("--open-noatime")
    } else if options.sparse && role == b'R' && features & feature::SPARSE == 0 {
        Some("--sparse")
    } else if options.fsync && role == b'R' && features & feature::FSYNC == 0 {
        Some("--fsync")
    } else if options.preallocate && role == b'R' && features & feature::PREALLOCATE == 0 {
        Some("--preallocate")
    } else if options.copy_devices && role == b'S' && features & feature::COPY_DEVICES == 0 {
        Some("--copy-devices")
    } else if options.write_devices && role == b'R' && features & feature::WRITE_DEVICES == 0 {
        Some("--write-devices")
    } else {
        None
    }
}

struct Hello {
    role: u8,
    features: u64,
    options: Options,
    paths: Vec<Vec<u8>>,
    /// Options the client asked for that this server does not implement.
    unsupported: Vec<&'static str>,
}

/// HELLO's boolean options this server does not implement, by slot. Each changes what a
/// transfer does, so a server that ignored one would copy, overwrite or keep the wrong
/// files: the client is refused instead (`clone`, `direct_new` and `dirs` are harmless
/// here, and `max_delete` means nothing without `del`).
const UNSUPPORTED_FLAGS: [(usize, &str); 4] =
    [(22, "--inplace"), (23, "--omit-dir-times"), (24, "--omit-link-times"), (31, "--safe-links")];

/// HELLO's integer options this server does not implement, by slot, when not zero.
const UNSUPPORTED_INTS: [(usize, &str); 2] = [(2, "--max-size"), (3, "--min-size")];

fn unsupported_options(flags: &[bool; 32], ints: &[i64; 7]) -> Vec<&'static str> {
    let flags = UNSUPPORTED_FLAGS.iter().filter(|(slot, _)| flags[*slot]).map(|(_, name)| *name);
    let ints = UNSUPPORTED_INTS.iter().filter(|(slot, _)| ints[*slot] != 0).map(|(_, name)| *name);
    flags.chain(ints).collect()
}

fn options_from_flags(flags: &[bool; 32], ints: &[i64; 7]) -> Options {
    Options {
        recursive: flags[0],
        dir_requested: flags[1],
        links: flags[2],
        copy_links: flags[3],
        perms: flags[4],
        times: flags[5],
        group: flags[6],
        owner: flags[7],
        devices: flags[8],
        specials: flags[9],
        compress: flags[10],
        dry_run: flags[11],
        del: flags[12],
        delete_excluded: flags[13],
        force: flags[14],
        update: flags[15],
        checksum: flags[16],
        size_only: flags[17],
        ignore_times: flags[18],
        ignore_existing: flags[19],
        existing: flags[20],
        one_fs: u8::from(flags[21]),
        ignore_errors: flags[30],
        modify_window: ints[4],
        max_delete: ints[6],
        numeric_ids: flags[25],
        itemize_level: u32::from(flags[26]),
        partial: flags[27],
        jobs: ints[5],
        compress_level: ints[1],
        announce_created: ints[0] > 0,
        ..Options::default()
    }
}

fn read_hello(payload: &[u8]) -> io::Result<(u64, Hello)> {
    let mut d = Decoder::new(payload);
    if d.raw(MAGIC.len()).map_err(protocol::decode_err)? != MAGIC {
        return protocol::bad("protocol error: bad hello from client");
    }
    let version = d.var().map_err(protocol::decode_err)?;
    let role = d.byte().map_err(protocol::decode_err)?;
    if version != VERSION {
        return Ok((
            version,
            Hello { role, features: 0, options: Options::default(), paths: Vec::new(), unsupported: Vec::new() },
        ));
    }
    let features = d.var().map_err(protocol::decode_err)?;
    let mut flags = [false; 32];
    for flag in flags.iter_mut() {
        *flag = d.byte().map_err(protocol::decode_err)? != 0;
    }
    let mut ints = [0i64; 7];
    for value in ints.iter_mut() {
        *value = d.svar().map_err(protocol::decode_err)?;
    }
    let rules = d.var().map_err(protocol::decode_err)?;
    if rules > 100_000 {
        return protocol::bad("protocol error: too many filter rules");
    }
    let mut filters = crate::filter::FilterList::default();
    for _ in 0..rules {
        let rule = d.str().map_err(protocol::decode_err)?.to_vec();
        filters.add_filter(&rule).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("protocol error: bad filter rule from client: {error}")))?;
    }
    let count = d.var().map_err(protocol::decode_err)?;
    if count > 1024 {
        return protocol::bad("protocol error: too many paths");
    }
    let mut paths = Vec::with_capacity(count as usize);
    for _ in 0..count {
        paths.push(d.str().map_err(protocol::decode_err)?.to_vec());
    }
    if !d.is_empty() {
        return protocol::bad("protocol error: trailing hello");
    }
    let mut options = options_from_flags(&flags, &ints);
    options.filters = filters;
    let unsupported = unsupported_options(&flags, &ints);
    Ok((version, Hello { role, features, options, paths, unsupported }))
}

fn write_message(output: &mut impl Write, kind: u8, code: u64, text: &str) -> io::Result<()> {
    let message = xs_wire::Message { kind, code, text: text.to_string() };
    xs_wire::write_frame(output, frame_type::MSG, &message.encode())
}

/// The server's protocol streams: stdin, and a duplicate of stdout, with fd 1 itself
/// pointed at /dev/null so nothing else can write protocol bytes (`remote.cpp:3218-3221`).
/// Both are plain files: `io::stdout()` is line buffered, and binary frames are full of newlines.
fn protocol_stdio() -> io::Result<(std::fs::File, std::fs::File)> {
    use std::os::unix::io::{AsFd, AsRawFd, FromRawFd};
    let output = std::fs::File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let null = std::fs::OpenOptions::new().write(true).open("/dev/null")?;
    ffi::redirect(null.as_raw_fd(), 1)?;
    // SAFETY: fd 0 is this process's stdin, which nothing else reads once the server runs.
    let input = unsafe { std::fs::File::from_raw_fd(0) };
    Ok((input, output))
}

/// The protocol input: it waits for data in polls of 100 ms, so the reader sees a worker's
/// stop request even when the peer goes quiet without closing its end.
struct StoppableInput<F> {
    inner: F,
    control: Arc<IoControl>,
}

impl<F: Read + std::os::unix::io::AsRawFd> Read for StoppableInput<F> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.control.stop_requested() {
                return Err(io::Error::other("stopped after a failure"));
            }
            if ffi::readable_within(self.inner.as_raw_fd(), 100)? {
                return self.inner.read(buffer);
            }
        }
    }
}

fn server<R: Read, W: Write + Send + 'static>(
    reader: &mut R,
    mut writer: W,
    server_options: &Options,
    control: Arc<IoControl>,
) -> io::Result<i32> {
    let _watchdog = Watchdog::spawn(control.clone());
    let mut input = ActivityReader::new(reader, control.clone());
    let Some(frame) =
        xs_wire::read_frame(&mut input).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
    else {
        return Ok(2);
    };
    if frame.kind != frame_type::HELLO {
        write_message(&mut writer, msg_kind::FATAL, 2, "protocol error: expected HELLO")?;
        writer.flush()?;
        return Ok(2);
    }
    let (version, mut hello) = read_hello(&frame.payload)?;
    hello.options.ownership = server_options.ownership.clone();
    // Automatic compression is a pushing client's choice: a server compresses only when the
    // client asks with -z, since an explicit "no compression" on its side never reaches the wire.
    hello.options.auto_compress = false;
    if version != VERSION {
        let text = format!("protocol version mismatch: client {version}, server {VERSION} (supports 4 and 3)");
        write_message(&mut writer, msg_kind::FATAL, 2, &text)?;
        writer.flush()?;
        return Ok(2);
    }
    if hello.role != b'R' && hello.role != b'S' {
        write_message(&mut writer, msg_kind::FATAL, 2, "protocol error: malformed hello options or role")?;
        writer.flush()?;
        return Ok(2);
    }
    if !hello.unsupported.is_empty() {
        let text = format!("the xs-rs server does not support {} yet; nothing was changed", hello.unsupported.join(", "));
        write_message(&mut writer, msg_kind::FATAL, 4, &text)?;
        writer.flush()?;
        return Ok(4);
    }
    let mut supported = if DataStreams::available() { SUPPORTED | feature::DATA_STREAMS } else { SUPPORTED };
    supported |= ciphers::feature_bit();
    if direct::server_address().is_some() {
        // `--direct` (F9) needs the address the client reached this server at.
        supported |= feature::DIRECT_TCP;
    }
    if server_options.object_store {
        // F12: what a bucket can keep, and nothing else.
        supported = transfer::objstore::FEATURES;
    }
    let features = hello.features & supported;
    if features & feature::XATTR_STREAM != 0 && features & feature::XATTRS == 0 {
        write_message(&mut writer, msg_kind::FATAL, 2, "protocol error: xattr streaming requires xattr metadata")?;
        writer.flush()?;
        return Ok(2);
    }
    if features & feature::XATTRS != 0 && features & feature::XATTR_STREAM == 0 {
        write_message(&mut writer, msg_kind::FATAL, 4, "peer does not support streamed --xattrs")?;
        writer.flush()?;
        return Ok(4);
    }
    if hello.features & feature::ACL_UUID != 0 && hello.features & feature::ACL_DARWIN == 0 {
        write_message(&mut writer, msg_kind::FATAL, 2, "protocol error: ACL UUID principals require Darwin ACL metadata")?;
        writer.flush()?;
        return Ok(2);
    }
    if hello.features & (feature::ACL_POSIX | feature::ACL_DARWIN) == (feature::ACL_POSIX | feature::ACL_DARWIN) {
        write_message(&mut writer, msg_kind::FATAL, 2, "protocol error: ambiguous ACL style")?;
        writer.flush()?;
        return Ok(2);
    }
    if (server_options.acls || hello.features & (feature::ACL_POSIX | feature::ACL_DARWIN) != 0)
        && features & acls::NATIVE_ACL == 0
    {
        write_message(&mut writer, msg_kind::FATAL, 4, "peer does not support the required ACL style")?;
        writer.flush()?;
        return Ok(4);
    }
    let list_only = features & feature::LIST != 0;
    if list_only && (hello.role != b'S' || features & acls::NATIVE_ACL != 0) {
        let text = if hello.role != b'S' { "protocol error: listing requires sender role" } else { "protocol error: ACL metadata is not valid for listing" };
        write_message(&mut writer, msg_kind::FATAL, 2, text)?;
        writer.flush()?;
        return Ok(2);
    }
    hello.options.list_only = list_only;
    hello.options.acls = features & acls::NATIVE_ACL != 0;
    hello.options.hard_links = features & feature::HLINK != 0;
    hello.options.executability = features & feature::EXECUTABILITY != 0;
    hello.options.atimes = u8::from(features & feature::ATIMES != 0);
    hello.options.open_noatime = features & feature::OPEN_NOATIME != 0;
    hello.options.fsync = features & feature::FSYNC != 0;
    hello.options.preallocate = features & feature::PREALLOCATE != 0;
    hello.options.copy_devices = features & feature::COPY_DEVICES != 0;
    hello.options.write_devices = features & feature::WRITE_DEVICES != 0;
    hello.options.all_types = features & feature::ALL_TYPES != 0;
    // As the C++ server keeps its own: rules given on the server's command line (an
    // explicitly configured --rsync-path), since the client's never travel.
    hello.options.chmod_rules = server_options.chmod_rules.clone();
    hello.options.am_server = true;
    hello.options.pushing = hello.role == b'R' && !server_options.local_peer;
    if !list_only && hello.options.ownership.requested() && features & feature::CHOWN == 0 {
        write_message(&mut writer, msg_kind::FATAL, 4, "peer does not support --chown")?;
        writer.flush()?;
        return Ok(4);
    }
    if !list_only
        && !hello.options.numeric_ids
        && (hello.options.owner || hello.options.group || hello.options.ownership.requested())
        && features & feature::IDMAP == 0
    {
        write_message(&mut writer, msg_kind::FATAL, 4, "peer does not support user/group name mapping (use --numeric-ids)")?;
        writer.flush()?;
        return Ok(4);
    }
    let mut answer = Encoder::new();
    answer.raw(MAGIC).var(VERSION).var(features);
    xs_wire::write_frame(&mut writer, frame_type::HELLO, &answer.bytes)?;
    writer.flush()?;
    control.note_write(true);
    if let Err((code, text)) = read_configuration(&mut input, &mut writer, &mut hello.options, features, hello.role, &control) {
        write_message(&mut writer, msg_kind::FATAL, code as u64, &text)?;
        writer.flush()?;
        return Ok(code);
    }
    if hello.role == b'R' {
        if hello.options.ownership.user_set {
            hello.options.owner = true;
        }
        if hello.options.ownership.group_set {
            hello.options.group = true;
        }
        if let Err(text) = hello.options.ownership.init() {
            write_message(&mut writer, msg_kind::FATAL, 1, &text)?;
            writer.flush()?;
            return Ok(1);
        }
    }
    let mut direct_streams = direct::Streams::default();
    if !list_only && features & feature::DIRECT_TCP != 0 {
        direct_streams = serve_direct(&mut input, &mut writer, features, control.keepalive_enabled(), hello.role == b'S')?;
    } else if !list_only && features & feature::DIRECT_RELAY != 0 {
        direct_streams = connect_for_relay(&mut input, &mut writer, features, control.keepalive_enabled(), hello.role == b'S')?;
    }

    if server_options.object_store {
        let Some(url) = hello.paths.first().filter(|_| hello.paths.len() == 1) else {
            write_message(&mut writer, msg_kind::FATAL, 1, "an object store serves one s3:// address")?;
            writer.flush()?;
            return Ok(1);
        };
        return if hello.role == b'R' {
            transfer::objstore::receive(&mut input, writer, &hello.options, features, url, control)
        } else {
            transfer::objstore::send(&mut input, writer, &hello.options, features, url, control)
        };
    }
    if list_only {
        let sources: Vec<OsString> = hello.paths.iter().map(|path| OsString::from_vec(cli::expand_home(path))).collect();
        listing::serve(&mut writer, &sources, &hello.options, features)
    } else if hello.role == b'R' {
        let dest = hello.paths.first().cloned().unwrap_or_else(|| b".".to_vec());
        let dest = cli::expand_home(&dest);
        run_receiver(&mut input, writer, &hello.options, features, &dest, control, None, data_streams(direct_streams, features).1)
    } else {
        let sources: Vec<OsString> = hello.paths.iter().map(|path| OsString::from_vec(cli::expand_home(path))).collect();
        run_sender(
            &mut input,
            writer,
            &hello.options,
            features,
            &sources,
            control,
            None,
            data_streams(direct_streams, features).0,
        )
    }
}

/// What this end's transfer carries file data on besides the control stream: `--direct`'s
/// connections when they came up, else a transport's pipes (`DATA_STREAMS`), else nothing.
fn data_streams(direct: direct::Streams, features: u64) -> (Vec<DataOut>, Vec<DataIn>) {
    if !direct.writers.is_empty() || !direct.readers.is_empty() {
        // Counted as the ssh pipe is, so --stats and the rate cover the file data too.
        let out = direct.writers.into_iter().map(|writer| Box::new(progress::Counted(writer)) as DataOut).collect();
        return (out, direct.readers.into_iter().map(|reader| DataIn::Sealed(progress::Counted(reader))).collect());
    }
    if features & feature::DATA_STREAMS == 0 {
        return (Vec::new(), Vec::new());
    }
    let pipes = DataStreams::take();
    (pipes.out.into_iter().map(|file| Box::new(file) as DataOut).collect(), pipes.input.into_iter().map(DataIn::Pipe).collect())
}

/// `--direct` (F9) on the server, after the configuration frames: listen where the client
/// reached this host, offer that and a fresh key inside ssh, then learn from the client
/// whether every connection came up. Declining (no address, the port taken) is an offer
/// with port 0; either way the transfer goes on.
fn serve_direct<R: Read, W: Write>(
    input: &mut R,
    writer: &mut W,
    features: u64,
    keepalive: bool,
    sending: bool,
) -> io::Result<direct::Streams> {
    let Some(frame) = protocol::read_checked(input, keepalive, features)? else {
        return protocol::bad("connection closed before the direct request");
    };
    if frame.kind != frame_type::DIRECT_REQUEST {
        return protocol::bad("protocol error: expected a direct request");
    }
    let (streams, port) = direct::decode_request(&frame.payload)?;
    let listening = match direct::server_address() {
        Some(address) => match direct::listen(address, port, streams) {
            Ok(listening) => Some(listening),
            Err(error) => {
                eprintln!(
                    "xs-rs: --direct: cannot listen on {}: {}",
                    std::net::SocketAddr::new(address, port),
                    errors::describe(&error)
                );
                None
            }
        },
        None => None,
    };
    let offer = listening.as_ref().map_or_else(|| direct::Offer::declined().encode(), |listening| listening.offer.encode());
    xs_wire::write_frame(writer, frame_type::DIRECT_OFFER, &offer)?;
    writer.flush()?;
    let Some(frame) = protocol::read_checked(input, keepalive, features)? else {
        return protocol::bad("connection closed before the direct connections were settled");
    };
    if frame.kind != frame_type::DIRECT_DONE || frame.payload.len() != 1 || frame.payload[0] > 1 {
        return protocol::bad("protocol error: malformed direct result");
    }
    let client_ok = frame.payload[0] == 1;
    match listening {
        Some(listening) => listening.finish(client_ok, sending),
        None if client_ok => protocol::bad("protocol error: the client accepted a declined direct offer"),
        None => Ok(direct::Streams::default()),
    }
}

/// `--direct` in a copy between two hosts (F11), on the server that receives: the client
/// passes on the sending server's offer, and this server connects to it as a client would.
/// The answer is DIRECT_DONE, with the reason after its byte when a connection failed.
fn connect_for_relay<R: Read, W: Write>(
    input: &mut R,
    writer: &mut W,
    features: u64,
    keepalive: bool,
    sending: bool,
) -> io::Result<direct::Streams> {
    let Some(frame) = protocol::read_checked(input, keepalive, features)? else {
        return protocol::bad("connection closed before the direct offer");
    };
    if frame.kind != frame_type::DIRECT_CONNECT || frame.payload.len() < 4 {
        return protocol::bad("protocol error: expected the sending host's direct offer");
    }
    let streams = u32::from_be_bytes(frame.payload[..4].try_into().unwrap());
    if streams == 0 || streams > direct::MAX_STREAMS {
        return protocol::bad("protocol error: bad direct stream count");
    }
    let offer = direct::Offer::decode(&frame.payload[4..])?;
    let result = match offer.address {
        Some(address) if offer.port != 0 => direct::connect(&offer, streams, sending).map_err(|error| {
            format!("no connection to {}: {}", std::net::SocketAddr::new(address, offer.port), errors::describe(&error))
        }),
        _ => Err("the sending host cannot listen for it".to_string()),
    };
    let mut answer = vec![u8::from(result.is_ok())];
    if let Err(text) = &result {
        answer.extend_from_slice(text.as_bytes());
    }
    xs_wire::write_frame(writer, frame_type::DIRECT_DONE, &answer)?;
    writer.flush()?;
    Ok(result.unwrap_or_default())
}

/// `--direct` (F9) on the client: ask for the streams, connect to what the server offers,
/// and tell it whether every one came up. Any failure keeps the file data on ssh, said once;
/// `Err` is the server's message when it stopped the transfer instead.
fn request_direct<R: Read, W: Write>(
    input: &mut R,
    output: &mut W,
    cli: &cli::Cli,
    features: u64,
    keepalive: bool,
    sending: bool,
) -> io::Result<Result<direct::Streams, xs_wire::Message>> {
    let streams = (parallel::sender_jobs(cli.options.jobs) as u32).min(direct::MAX_STREAMS);
    xs_wire::write_frame(output, frame_type::DIRECT_REQUEST, &direct::encode_request(streams, cli.options.direct_port))?;
    output.flush()?;
    let Some(frame) = protocol::read_checked(input, keepalive, features)? else {
        return protocol::bad("connection closed before the direct offer");
    };
    if frame.kind == frame_type::MSG {
        return Ok(Err(xs_wire::Message::decode(&frame.payload).map_err(protocol::decode_err)?));
    }
    if frame.kind != frame_type::DIRECT_OFFER {
        return protocol::bad("protocol error: expected a direct offer");
    }
    let offer = direct::Offer::decode(&frame.payload)?;
    let result = match offer.address {
        Some(address) if offer.port != 0 => direct::connect(&offer, streams, sending).map_err(|error| {
            format!("no connection to {}: {}", std::net::SocketAddr::new(address, offer.port), errors::describe(&error))
        }),
        _ => Err("the server cannot listen for it".to_string()),
    };
    xs_wire::write_frame(output, frame_type::DIRECT_DONE, &[u8::from(result.is_ok())])?;
    output.flush()?;
    match result {
        Ok(direct_streams) => {
            if cli.verbose > 1 {
                eprintln!(
                    "xs-rs: --direct: file data on {streams} TCP connections to {}",
                    offer.address.map_or_else(String::new, |a| a.to_string())
                );
            }
            Ok(Ok(direct_streams))
        }
        Err(text) => {
            if cli.verbose >= 0 {
                eprintln!("xs-rs: --direct: {text}; file data stays on ssh");
            }
            Ok(Ok(direct::Streams::default()))
        }
    }
}

fn client_hello(cli: &cli::Cli, role: u8, paths: &[OsString], features: u64) -> Vec<u8> {
    let o = &cli.options;
    let mut e = Encoder::new();
    e.raw(MAGIC).var(VERSION).byte(role).var(features);
    let flags = [
        o.recursive,
        o.dir_requested,
        o.links,
        o.copy_links,
        o.perms,
        o.times,
        o.group,
        o.owner,
        o.devices,
        o.specials,
        o.compress,
        o.dry_run,
        o.del,
        o.delete_excluded,
        o.force,
        o.update,
        o.checksum,
        o.size_only,
        o.ignore_times,
        o.ignore_existing,
        o.existing,
        o.one_fs > 0,
        false,
        false,
        false,
        o.numeric_ids,
        o.itemize_level > 0 || o.out_format_set || o.log_format.is_some(),
        o.partial,
        false,
        false,
        o.ignore_errors,
        false,
    ];
    for flag in flags {
        e.byte(flag as u8);
    }
    // The level the server sees: -i counts as -v for the "created directory" line, which
    // -q keeps out of the log too unless this side writes the directory itself.
    let verbose = if o.announce_created && cli.verbose >= 0 { cli.verbose.max(1) } else { cli.verbose };
    for value in [verbose, o.compress_level, 0, 0, o.modify_window, o.jobs, o.max_delete] {
        e.svar(value);
    }
    let rules = if o.filters.needs_extended() { Vec::new() } else { o.filters.to_strings() };
    e.var(rules.len() as u64);
    for rule in &rules {
        e.str(rule);
    }
    e.var(paths.len() as u64);
    for path in paths {
        e.str(path.as_bytes());
    }
    e.into_bytes()
}

/// `iroh:` addresses: xs-helper as the remote shell, from `$XS_HELPER`, beside this program,
/// or on PATH.
fn helper_command(host: &[u8]) -> Command {
    let beside =
        std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.join("xs-helper"))).filter(|path| path.is_file());
    let program = std::env::var_os("XS_HELPER")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .or(beside)
        .unwrap_or_else(|| std::path::PathBuf::from("xs-helper"));
    let mut command = Command::new(program);
    command.arg("connect").arg(OsStr::from_bytes(host));
    command
}

/// `--require-pq` for `iroh:` addresses: xs-helper refuses a connection whose TLS handshake
/// agreed on a classical key exchange.
fn require_pq_of_helper(command: &mut Command, cli: &cli::Cli) {
    if transport::require_pq(cli) {
        command.env("XS_HELPER_REQUIRE_PQ", "1");
    }
}

pub use api::{Cancel, Message, Report, Stream, Transfer};

/// Starts a peer: its remote shell, or the local `xs-rs --server`. In a library run it gets a
/// process group of its own (the caller's terminal's Ctrl-C is the caller's to handle), its
/// stderr goes to the run's messages, and the run's cancel stops it.
fn start_peer(command: &mut Command) -> io::Result<Child> {
    let context = context::current();
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    if !context.library {
        return command.stderr(Stdio::inherit()).spawn();
    }
    use std::os::unix::process::CommandExt;
    let mut child = command.process_group(0).stderr(Stdio::piped()).spawn()?;
    if let Some(stderr) = child.stderr.take() {
        let _ = context::spawn_named("peer-stderr", move || {
            for line in io::BufRead::split(BufReader::new(stderr), b'\n') {
                let Ok(line) = line else { break };
                progress::stderr_line(&String::from_utf8_lossy(&line));
            }
        });
    }
    context.started(child.id());
    Ok(child)
}

fn spawn_peer(cli: &cli::Cli, host: &[u8], local: bool, iroh: bool) -> io::Result<Child> {
    if local {
        let program = match context::with(|context| context.library.then(|| context.program.clone())) {
            Some(Some(program)) => program,
            Some(None) => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "a local copy needs the xs-rs program as its peer: name it with Transfer::program",
                ))
            }
            None => std::env::current_exe()?,
        };
        let mut command = Command::new(program);
        // An object store (F12) pushes and pulls as a remote server does: no --local-peer.
        command.arg("--server").arg(if cli.options.object_store { "--object-store" } else { "--local-peer" });
        if cli.options.ownership.requested() {
            let mut value = cli.options.ownership.user.clone();
            if cli.options.ownership.group_set {
                value.push(b':');
                value.extend_from_slice(&cli.options.ownership.group);
            }
            let mut argument = b"--chown=".to_vec();
            argument.extend_from_slice(&value);
            command.arg(OsString::from_vec(argument));
        }
        return start_peer(&mut command);
    }
    let (mut command, watch) = if iroh { (helper_command(host), None) } else { remote::transfer_command(cli, host)? };
    require_pq_of_helper(&mut command, cli);
    match &cli.rsync_path {
        Some(program) => {
            command.arg(program);
        }
        None => {
            let lookup = remote::lookup_command(std::env::var_os("XSYNC_REMOTE_PATH").as_deref());
            command.arg(OsString::from_vec(lookup));
        }
    }
    command.arg("--server");
    DataStreams::hand_to(&mut command)?;
    let child = start_peer(&mut command);
    DataStreams::close_peer_ends();
    // ssh's log (transport.rs), once ssh is running; dropped unread, its FIFO goes.
    if let (Ok(_), Some(watch)) = (&child, watch) {
        watch.start();
    }
    match child {
        Err(error) if iroh && error.kind() == io::ErrorKind::NotFound => Err(io::Error::new(
            error.kind(),
            "iroh: addresses need xs-helper: build it (cargo build --release -p xs-helper) and put it beside xs-rs or on PATH, or name it in XS_HELPER",
        )),
        child => child,
    }
}

fn load_files_from(cli: &mut cli::Cli) -> io::Result<Vec<u8>> {
    if let Some(content) = cli.files_from_content.take() {
        return Ok(content);
    }
    let Some(path) = cli.files_from.clone() else {
        return Ok(Vec::new());
    };
    use std::os::unix::ffi::OsStrExt;
    if path.as_bytes() == b"-" {
        let mut content = Vec::new();
        io::stdin().read_to_end(&mut content)?;
        Ok(content)
    } else {
        std::fs::read(path)
    }
}

/// No server program on the remote: fall back to rsync, or say how to install one.
fn remote_missing(cli: &cli::Cli, host: &[u8], files_content: &[u8]) -> i32 {
    let host = String::from_utf8_lossy(host);
    let reason = match &cli.rsync_path {
        Some(program) => format!("the remote program {} was not found on {host}", program.to_string_lossy()),
        None => format!("xs-rs is not installed on {host} (install it with: xs-rs --install {host})"),
    };
    let stdin = (cli.files_from.as_deref() == Some(OsStr::new("-"))).then_some(files_content);
    fallback::run_rsync(cli, &reason, remote::NOT_FOUND, stdin)
}

fn listing_printer(cli: &cli::Cli) -> listing::Printer {
    listing::Printer {
        links: cli.options.links,
        ungrouped: cli.human_ungrouped,
        raw_names: cli.options.raw_names,
        quiet: cli.verbose < 0,
    }
}

/// After a listing: `--stats` and `-v` totals, which count what was listed and nothing sent.
fn listing_summary(cli: &cli::Cli) {
    let text = progress::summary(cli.stats, cli.verbose, false, cli.human > 0);
    progress::ui_write(false, text.as_bytes());
    logfile::totals(&progress::summary(cli.stats, cli.verbose_given, false, cli.human > 0));
}

/// One server this client talks to, once it has answered the HELLO.
struct Peer {
    child: Child,
    control: Arc<IoControl>,
    watchdog: Watchdog,
    input: ActivityReader<BufReader<StoppableInput<progress::Counted<std::process::ChildStdout>>>>,
    output: BufWriter<progress::Counted<std::process::ChildStdin>>,
    features: u64,
}

impl Peer {
    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Start the server on `host`, send it a HELLO for `paths` and check its answer: the features both
/// ends agree on, of those in `advertised`. `Err` is the exit code when it ended here, said
/// already (or handed to rsync, for an older server's listing).
#[allow(clippy::too_many_arguments)]
fn open_peer(
    cli: &cli::Cli,
    host: &[u8],
    local: bool,
    iroh: bool,
    role: u8,
    paths: &[OsString],
    advertised: u64,
    files_content: &[u8],
) -> io::Result<Result<Peer, i32>> {
    let push = role == b'R';
    let hello = client_hello(cli, role, paths, advertised);
    let list_only = cli.options.list_only;
    let mut child = match spawn_peer(cli, host, local, iroh) {
        Ok(child) => child,
        // What --require-pq cannot enforce: refused before connecting.
        Err(error) if error.kind() == io::ErrorKind::Unsupported => {
            eprintln!("xs-rs: {error}");
            return Ok(Err(4));
        }
        Err(error) => return Err(error),
    };
    let control = Arc::new(IoControl::new());
    control.configure(0, cli.options.timeout, false);
    let _watchdog = Watchdog::spawn(control.clone());
    let stdout = StoppableInput { inner: progress::Counted(child.stdout.take().unwrap()), control: control.clone() };
    let mut input = ActivityReader::new(BufReader::with_capacity(256 << 10, stdout), control.clone());
    let mut output = BufWriter::new(progress::Counted(child.stdin.take().unwrap()));
    if let Err(error) = xs_wire::write_frame(&mut output, frame_type::HELLO, &hello).and_then(|()| output.flush()) {
        let status = child.wait()?;
        if !local && status.code() == Some(remote::NOT_FOUND) {
            return Ok(Err(remote_missing(cli, host, files_content)));
        }
        return Err(error);
    }
    control.note_write(true);

    let reply: Frame = loop {
        let Some(frame) = protocol::read_checked(&mut input, false, 0)? else {
            let status = child.wait()?;
            // Nothing answered: a remote shell's 127 means there was no program to run.
            if !local && status.code() == Some(remote::NOT_FOUND) {
                return Ok(Err(remote_missing(cli, host, files_content)));
            }
            if !local && !iroh && transport::require_pq(cli) {
                transport::finish();
                if let Some(reason) = transport::refusal(&String::from_utf8_lossy(host)) {
                    eprintln!("xs-rs: {reason}");
                    return Ok(Err(4));
                }
            }
            return Ok(Err(status.code().unwrap_or(12)));
        };
        match frame.kind {
            frame_type::HELLO => break frame,
            frame_type::MSG => {
                let message = xs_wire::Message::decode(&frame.payload).map_err(protocol::decode_err)?;
                if message.kind == msg_kind::FATAL {
                    if !message.text.is_empty() {
                        eprintln!("xs-rs: {}", message.text);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(Err(message.code as i32));
                }
                if !message.text.is_empty() {
                    eprintln!("xs-rs: {}", message.text);
                }
            }
            other => {
                let _ = child.kill();
                let _ = child.wait();
                return protocol::bad(format!("protocol error: unexpected frame {other} from server"));
            }
        }
    };
    let mut d = Decoder::new(&reply.payload);
    if d.raw(MAGIC.len()).map_err(protocol::decode_err)? != MAGIC {
        return protocol::bad("protocol error: the remote side did not answer as xs");
    }
    let version = d.var().map_err(protocol::decode_err)?;
    if version != VERSION {
        eprintln!("xs-rs: protocol version mismatch: client {VERSION}, server {version}");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(2));
    }
    let features = d.var().map_err(protocol::decode_err)? & advertised;
    if !d.is_empty() {
        return protocol::bad("protocol error: malformed server hello");
    }
    if !local && !iroh && ciphers::is_ssh(&remote::shell_words(cli)) {
        // K1: what this host pair has, for the next run's cipher; K3/K4: what ssh agreed.
        ciphers::remember(host, features & feature::AES_HARDWARE != 0);
        let name = String::from_utf8_lossy(host);
        if transport::require_pq(cli) {
            if let Some(reason) = transport::confirm_pq(&name) {
                eprintln!("xs-rs: {reason}");
                let _ = child.kill();
                let _ = child.wait();
                return Ok(Err(4));
            }
        } else if cli.verbose >= 0 {
            if let Some(warning) = transport::classical_warning(&name) {
                progress::eprint(&format!("xs-rs: {warning}"));
            }
        }
    }
    if cli.options.dry_run && push && features & feature::DRY_RUN == 0 {
        // A receiver without the bit (xs-rs 0.1.0, or C++ xs) cannot be told apart from one
        // that ignores the dry_run option and writes, so nothing is sent.
        eprintln!("xs-rs: the receiving xs does not confirm dry-run support; refusing -n rather than risk writing (upgrade xs-rs on the receiving side)");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if cli.options.dry_run && push && cli.verbose >= 0 && features & feature::PROGRESS_ACK == 0 {
        eprintln!("xs-rs: peer does not support dry-run transfer totals (use --quiet to omit the summary)");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if cli.options.direct && features & feature::DIRECT_TCP == 0 && cli.verbose >= 0 {
        eprintln!("xs-rs: --direct: the server cannot offer it (it needs xs-rs with --direct support, reached over ssh); file data stays on ssh");
    }
    if cli.options.dest_index && push && !list_only && features & feature::DEST_INDEX == 0 {
        eprintln!("xs-rs: the receiving side keeps no index (it needs xs-rs with --dest-index support); listing everything");
    }
    if let Some(option) = missing_attribute_feature(&cli.options, features, role).filter(|_| !list_only) {
        eprintln!("xs-rs: peer does not support {option}");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if !list_only && cli.options.hard_links && features & feature::HLINK == 0 {
        eprintln!("xs-rs: peer does not support hard-link preservation");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if !list_only && cli.options.ownership.requested() && features & feature::CHOWN == 0 {
        eprintln!("xs-rs: peer does not support --chown");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if !list_only
        && !cli.options.numeric_ids
        && (cli.options.owner || cli.options.group || cli.options.ownership.requested())
        && features & feature::IDMAP == 0
    {
        eprintln!("xs-rs: peer does not support user/group name mapping (use --numeric-ids)");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if (cli.options.bwlimit != 0 || cli.options.timeout != 0) && features & feature::IO_CONTROL == 0 {
        eprintln!("xs-rs: peer does not support bandwidth limits and idle timeouts");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if !list_only
        && cli.options.compress
        && cli.options.skip_compress_set
        && role == b'S'
        && features & feature::COMPRESS_POLICY == 0
    {
        eprintln!("xs-rs: peer does not support --skip-compress");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if list_only && features & feature::LIST == 0 {
        // An older server: rsync can list it, with the arguments as they were given.
        let _ = child.kill();
        let _ = child.wait();
        let stdin = (cli.files_from.as_deref() == Some(OsStr::new("-"))).then_some(files_content);
        return Ok(Err(fallback::run_rsync(cli, "peer does not support source listing", 4, stdin)));
    }
    if cli.options.files_from_set && features & feature::FILES_FROM == 0 {
        eprintln!("xs-rs: peer does not support --files-from");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if cli.options.relative && features & feature::RELATIVE == 0 {
        eprintln!("xs-rs: peer does not support --relative");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if cli.options.filters.needs_extended() && features & feature::FILTERS == 0 {
        eprintln!("xs-rs: peer does not support extended filters");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if features & feature::XATTR_STREAM != 0 && features & feature::XATTRS == 0 {
        eprintln!("xs-rs: protocol error: xattr streaming requires xattr metadata");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(2));
    }
    if !list_only && cli.options.xattrs != 0 && features & feature::XATTRS == 0 {
        eprintln!("xs-rs: peer does not support --xattrs");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if features & feature::XATTRS != 0 && features & feature::XATTR_STREAM == 0 {
        eprintln!("xs-rs: peer does not support streamed --xattrs");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if !list_only && cli.options.acls && features & acls::NATIVE_ACL == 0 {
        eprintln!("xs-rs: peer does not support the required ACL style");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    Ok(Ok(Peer { child, control, watchdog: _watchdog, input, output, features }))
}

/// Send the server the configuration frames `features` calls for, as the client with
/// `role`. `Err` is the exit code when the server refused, said already.
fn configure_peer(peer: &mut Peer, cli: &cli::Cli, role: u8, files_content: &[u8]) -> io::Result<Result<(), i32>> {
    let push = role == b'R';
    let Peer { child, control, input, output, features, .. } = peer;
    let features = *features;
    if features & feature::IO_CONTROL != 0 {
        let config = Config::Io { bwlimit: cli.options.bwlimit, timeout: u64::from(cli.options.timeout) }.encode();
        control.configure(cli.options.bwlimit, cli.options.timeout, true);
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        control.note_write(true);
    }
    if features & feature::COMPRESS_POLICY != 0 {
        let config = Config::Compress {
            explicit_level: cli.options.compress_level_explicit,
            skip_compress: cli.options.skip_compress.clone(),
        }
        .encode();
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        control.note_write(true);
    }
    if features & feature::XATTRS != 0 {
        let config = Config::Xattr(cli.options.xattrs).encode();
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        control.note_write(true);
    }
    if features & acls::NATIVE_ACL != 0 {
        let config = Config::Acl.encode();
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        control.note_write(true);
    }
    if features & feature::CHOWN != 0 {
        let (user, group) = if push {
            (cli.options.ownership.user.clone(), cli.options.ownership.group.clone())
        } else {
            (Vec::new(), Vec::new())
        };
        let config = Config::Chown { user, group }.encode();
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        control.note_write(true);
    }
    if features & feature::SPARSE != 0 {
        let config = Config::Sparse.encode();
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        control.note_write(true);
    }
    if features & feature::RELATIVE != 0 {
        let config = Config::Relative.encode();
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        control.note_write(true);
    }
    if features & feature::FILES_FROM != 0 {
        let config = Config::Files { mode: 1, from0: cli.options.from0, path: Vec::new() }.encode();
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        let mut written = 0;
        while written < files_content.len() {
            let end = (written + 65536).min(files_content.len());
            let frame = xs_wire::config::files_data(&files_content[written..end]).map_err(protocol::decode_err)?;
            xs_wire::write_frame(output, frame.kind, &frame.payload)?;
            written = end;
        }
        let end = xs_wire::config::files_end(files_content.len() as u64);
        xs_wire::write_frame(output, end.kind, &end.payload)?;
        output.flush()?;
        let Some(frame) = protocol::read_checked(input, true, features)? else {
            return Ok(Err(12));
        };
        if frame.kind == frame_type::MSG {
            let message = xs_wire::Message::decode(&frame.payload).map_err(protocol::decode_err)?;
            if !message.text.is_empty() {
                eprintln!("xs-rs: {}", message.text);
            }
            let _ = child.kill();
            let _ = child.wait();
            return Ok(Err(message.code as i32));
        }
        if frame.kind != frame_type::FILES_CONFIG || frame.payload.len() != 1 || frame.payload[0] > 1 {
            return protocol::bad("protocol error: malformed files-from acknowledgement");
        }
        control.note_write(true);
    }
    if features & feature::FILTERS != 0 {
        let cvs = if features & feature::CVS_FILTERS != 0 { Some(cli.options.cvs_exclude) } else { None };
        let config = Config::Filter { cvs, rules: cli.options.filters.to_strings() }.encode();
        if config.payload.len() > 1024 * 1024 {
            eprintln!("xs-rs: filter configuration exceeds 1 MiB");
            let _ = child.kill();
            let _ = child.wait();
            return Ok(Err(4));
        }
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        control.note_write(true);
    }
    if features & feature::DELETE_AFTER != 0 {
        let config = Config::Delete.encode();
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        control.note_write(true);
    }
    if features & feature::DIR_OUTPUT != 0 {
        let config = Config::Output {
            attrs: cli.options.output_attrs,
            unchanged: cli.options.output_unchanged,
            mkpath: cli.options.mkpath,
            delete_before: cli.options.delete_before,
        }
        .encode();
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        control.note_write(true);
    }
    Ok(Ok(()))
}

pub(crate) fn run_client(cli: &mut cli::Cli) -> io::Result<i32> {
    if cli.watch && !cli.watch_child {
        return watch::run(cli);
    }
    if cli.watch_child {
        // rsync knows neither --watch nor a run of only some directories: a watch's run
        // fails instead, and its first run says how to install xs-rs on the peer.
        cli.fallback = Some(false);
    }
    if transport::require_pq(cli) {
        // rsync would open an ssh connection of its own, without the requirement.
        cli.fallback = Some(false);
    }
    let list_only = cli.options.list_only;
    if cli.paths.len() < 2 && !(list_only && !cli.paths.is_empty()) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "usage: xs-rs [options] SRC... DEST"));
    }
    // Progress is on for a terminal unless asked otherwise; -q turns it off, as in C++ xs.
    let progress_on = !list_only && cli.verbose >= 0 && progress::wanted(cli.progress);
    cli.options.progress = progress_on;
    output::set_human(cli.human);
    output::set_quiet(cli.verbose < 0);
    // As rsync: a log that cannot be opened is reported, then ignored.
    if let Some(path) = cli.log_file.clone() {
        if !logfile::open(&path) {
            cli.options.log_format = None;
            cli.options.configure_output();
        }
    }
    progress::begin();
    let files_content = load_files_from(cli)?;
    if cli.options.files_from_set {
        let mut record = Vec::new();
        let mut names = Vec::new();
        crate::config::parse_names(&files_content, cli.options.from0, &mut names, &mut record);
        cli.options.file_names = names;
    }
    let specs: Vec<cli::RemoteSpec> = cli.paths.iter().map(|path| cli::parse_remote(path)).collect();
    let remote_indices: Vec<usize> = specs.iter().enumerate().filter(|(_, spec)| spec.remote).map(|(i, _)| i).collect();
    let local = remote_indices.is_empty();
    if list_only {
        // Every path is a source: listed here, or all of them listed by one remote server.
        if local {
            logfile::line("building file list");
            let code = listing::local(&cli.paths, &cli.options, &listing_printer(cli))?;
            listing_summary(cli);
            return Ok(code);
        }
        if remote_indices.len() != specs.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a listing's sources must be all local or all remote"));
        }
    }
    // F12: an s3:// end is served by `xs-rs --server --object-store`, started here.
    let object_store = cli.paths.iter().any(|path| cli::object_url(path));
    if object_store {
        if let Err(text) = object_store_usage(cli, &specs) {
            eprintln!("xs-rs: {text}");
            return Ok(1);
        }
        // rsync has no way to reach a bucket.
        cli.fallback = Some(false);
        cli.options.object_store = true;
        cli.options.dest_index = false;
        if cli.options.direct {
            if cli.verbose >= 0 {
                eprintln!("xs-rs: --direct is for a remote host over ssh; ignored for an s3:// address");
            }
            cli.options.direct = false;
        }
    }
    // F11: both ends on other hosts. rsync refuses this; relay.rs runs one server on each.
    let between_hosts = !object_store && !list_only && remote_indices.len() > 1 && specs.last().is_some_and(|spec| spec.remote);
    let push = !list_only && !between_hosts && (local || remote_indices.iter().all(|&i| i + 1 == cli.paths.len()));
    // `iroh:ID/PATH` (F8): xs-helper carries the session, so there is no remote shell to name
    // and no rsync to fall back to.
    let iroh = remote_indices.iter().any(|&i| specs[i].iroh);
    if iroh {
        if remote_indices.iter().any(|&i| !specs[i].iroh || specs[i].host.is_empty()) {
            eprintln!("xs-rs: an iroh: address needs the peer's ID (iroh:ID/PATH), and cannot be mixed with other hosts");
            return Ok(1);
        }
        if cli.rsh.is_some() {
            eprintln!("xs-rs: iroh: addresses use xs-helper as their transport; leave out -e");
            return Ok(1);
        }
        cli.fallback = Some(false);
    }
    if between_hosts {
        if cli.options.journal || cli.watch_batch.is_some() {
            eprintln!("xs-rs: --journal and --watch run on the source's host: run them there, as a push");
            return Ok(1);
        }
        if cli.options.dest_index && cli.options.atimes > 0 {
            eprintln!("xs-rs: --dest-index does not work with -U (--atimes)");
            return Ok(1);
        }
        if cli.options.direct && iroh {
            if cli.verbose >= 0 {
                eprintln!("xs-rs: --direct is for hosts reached over ssh; ignored for iroh: addresses");
            }
            cli.options.direct = false;
        }
        return relay::run(cli, &specs, &files_content, progress_on);
    }
    if cli.options.direct && (local || iroh || list_only) {
        if !list_only && cli.verbose >= 0 {
            let reason = if local { "a local copy" } else { "an iroh: address, which has its own connections" };
            eprintln!("xs-rs: --direct is for a remote host over ssh; ignored for {reason}");
        }
        cli.options.direct = false;
    }
    logfile::line(if push { "building file list" } else { "receiving file list" });
    let (host, remote_paths, local_sources, local_dest): (Vec<u8>, Vec<Vec<u8>>, Vec<OsString>, Vec<u8>) = if local {
        let dest = cli.paths.last().unwrap().as_bytes().to_vec();
        (Vec::new(), vec![dest.clone()], cli.paths[..cli.paths.len() - 1].to_vec(), dest)
    } else if push {
        let dest_spec = &specs[*remote_indices.last().unwrap()];
        (dest_spec.host.clone(), vec![dest_spec.path.clone()], cli.paths[..cli.paths.len() - 1].to_vec(), Vec::new())
    } else {
        let dest = cli.paths.last().unwrap().as_bytes().to_vec();
        let sources: Vec<OsString> = cli.paths[..cli.paths.len() - 1].to_vec();
        let mut remote = Vec::new();
        for &index in &remote_indices {
            remote.push(specs[index].path.clone());
        }
        (specs[remote_indices[0]].host.clone(), remote, sources, dest)
    };
    if cli.options.dest_index && cli.options.atimes > 0 && !list_only {
        // Access times change whenever a file is read: an index cannot keep them.
        eprintln!("xs-rs: --dest-index does not work with -U (--atimes)");
        return Ok(1);
    }
    if cli.options.journal && !list_only {
        if let Err(text) = journal_usage(cli, push) {
            eprintln!("xs-rs: {text}");
            return Ok(1);
        }
        cli.options.journal_dest = journal::destination_key(&host, remote_paths.first().map_or(&local_dest, |path| path));
        journal::set_verbose(cli.verbose);
    }
    if let Some(file) = cli.watch_batch.clone() {
        // One run of a watch (watch.rs): only the directories it saw change.
        match watch::read_batch(&file) {
            Ok(batch) => cli.options.watch_changes = Some(Arc::new(batch)),
            Err(error) => {
                eprintln!("xs-rs: {}: {}", file.to_string_lossy(), errors::describe(&error));
                return Ok(12);
            }
        }
    }
    let role = if push { b'R' } else { b'S' };
    cli.options.pushing = push;
    if !local && !object_store {
        DataStreams::for_client()?;
    }
    let hello_paths: Vec<OsString> = remote_paths.iter().map(|p| OsString::from_vec(p.clone())).collect();

    let advertised = client_advertised(&cli.options, cli.verbose, role);
    let mut peer = match open_peer(cli, &host, local || object_store, iroh, role, &hello_paths, advertised, &files_content)? {
        Ok(peer) => peer,
        Err(code) => return Ok(code),
    };
    if let Err(code) = configure_peer(&mut peer, cli, role, &files_content)? {
        return Ok(code);
    }
    let Peer { mut child, control, watchdog: _watchdog, mut input, mut output, features } = peer;
    let mut direct_streams = direct::Streams::default();
    if !list_only && features & feature::DIRECT_TCP != 0 {
        match request_direct(&mut input, &mut output, cli, features, control.keepalive_enabled(), push)? {
            Ok(streams) => direct_streams = streams,
            Err(message) => {
                if !message.text.is_empty() {
                    eprintln!("xs-rs: {}", message.text);
                }
                let _ = child.kill();
                let _ = child.wait();
                return Ok(message.code as i32);
            }
        }
        control.note_write(true);
    }
    if list_only {
        let code = listing::receive(&mut input, &cli.options, features, &listing_printer(cli));
        drop(output);
        // LIST_END is the last thing a server says.
        let trailing = code.is_ok() && input.read(&mut [0u8]).is_ok_and(|read| read > 0);
        drop(input);
        if trailing {
            let _ = child.kill();
            let _ = child.wait();
            eprintln!("xs-rs: protocol error: data after listing completion");
            return Ok(2);
        }
        let status = child.wait()?;
        let mut code = code?;
        if code == 0 && status.code() != Some(0) {
            code = status.code().unwrap_or(12);
            eprintln!("xs-rs: remote shell exited after listing with code {code}");
        }
        listing_summary(cli);
        return Ok(code);
    }
    if !push {
        if let Err(text) = cli.options.ownership.init() {
            eprintln!("xs-rs: {text}");
            let _ = child.kill();
            let _ = child.wait();
            return Ok(1);
        }
    }

    if cli.verbose > 0 {
        let line: &[u8] = if push { b"sending incremental file list\n" } else { b"receiving incremental file list\n" };
        progress::ui_write(false, line);
    }
    let mut events = output::Output::new(&cli.options, cli.verbose);
    if !push {
        events.set_destination(std::path::Path::new(OsStr::from_bytes(&local_dest)));
    }
    // A push's bar follows what the receiver acknowledges as written.
    progress::stats().acknowledged.store(push && features & feature::PROGRESS_ACK != 0, std::sync::atomic::Ordering::Relaxed);
    if progress_on {
        progress::start(progress::Settings {
            mode: cli.progress_mode,
            pushing: push,
            compress: cli.options.compress,
            dry_run: cli.options.dry_run,
        });
    }
    cli.options.all_types = features & feature::ALL_TYPES != 0;
    let (data_out, data_in) = data_streams(direct_streams, features);
    let result = if push {
        run_sender(&mut input, output, &cli.options, features, &local_sources, control, Some(&mut events), data_out)
    } else {
        run_receiver(&mut input, output, &cli.options, features, &local_dest, control, Some(&mut events), data_in)
    };
    events.flush();
    drop(input);
    let finished = matches!(result, Ok(0 | 23 | 24 | 25));
    if progress_on {
        progress::stop(finished, *result.as_ref().unwrap_or(&12));
    }
    if finished {
        let text = progress::summary(cli.stats, cli.verbose, cli.options.dry_run, cli.human > 0);
        progress::ui_write(false, text.as_bytes());
        logfile::totals(&progress::summary(cli.stats, cli.verbose_given, cli.options.dry_run, cli.human > 0));
    }
    if matches!(result, Ok(0)) {
        // DONE settled it: the receiver has published everything, and its code carries the
        // sender's. ssh delivers what is left and closes its channel on its own; waiting for
        // that costs a round trip. A failure still waits for the remote's status below.
        return Ok(0);
    }
    let status = child.wait()?;
    let code = result?;
    if code == 12 && status.code() == Some(30) {
        eprintln!("xs-rs: remote peer timed out in data send/receive");
        return Ok(30);
    }
    if code != 0 {
        Ok(code)
    } else {
        Ok(status.code().unwrap_or(0))
    }
}

/// `xs-rs`: the whole program, as the `xs-rs` binary and the `xcalibur` multicall binary run it.
pub fn main() {
    buffers::limit_arenas();
    // Before any thread starts, so that every thread inherits the blocked signals.
    signals::install(std::env::args_os().any(|arg| arg == "--server"));
    // Reading the umask sets it for a moment: done here, no other thread can create a file
    // under the wrong mask meanwhile.
    ffi::current_umask();
    let mut cli = match cli::parse(std::env::args_os().skip(1).collect()) {
        Ok(cli) => cli,
        Err(message) => {
            eprintln!("xs-rs: {message}");
            std::process::exit(1);
        }
    };
    if cli.help {
        println!("{HELP}");
        return;
    }
    if cli.version {
        println!("xs-rs {} (protocol {}, git {})", env!("CARGO_PKG_VERSION"), VERSION, env!("XS_RS_GIT"));
        return;
    }
    if let Some(host) = cli.install.clone() {
        let code = remote::install(&cli, &host, cli.options.force).unwrap_or_else(|error| {
            eprintln!("xs-rs: {error}");
            11
        });
        std::process::exit(code);
    }
    let result = if cli.server {
        DataStreams::inherited();
        match protocol_stdio() {
            Ok((input, output)) => {
                let control = Arc::new(IoControl::new());
                let input = StoppableInput { inner: input, control: control.clone() };
                let mut reader = BufReader::with_capacity(256 << 10, input);
                server(&mut reader, BufWriter::new(output), &cli.options, control)
            }
            Err(error) => Err(error),
        }
    } else {
        run_client(&mut cli)
    };
    if !matches!(result, Ok(0)) {
        // ssh's own last words (why it could not connect) before the client's.
        transport::finish();
    }
    match result {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("xs-rs: {error}");
            let code = if error.kind() == io::ErrorKind::InvalidData { 2 } else { 12 };
            std::process::exit(code);
        }
    }
}

/// `xs-rs --help`. Each option here is in [`OPTIONS`], which the man page is made from.
const HELP: &str = "xs-rs: a Rust xs speaking the version 4 stream

usage: xs-rs [options] SRC... DEST
       xs-rs --server

  -a, --archive             archive mode
  -n, --dry-run             show what would change and write nothing
  -j, --jobs=N              worker threads (default 4; -jN splits one large file)
  -z, --compress            zstd frames
      --no-auto-compress    pushing without -z, never compress (by default a pushing
                            client compresses while the link is slower than compression)
  -e COMMAND                remote shell (or $XSYNC_RSH, $RSYNC_RSH)
      --rsync-path=P        remote program (default: xs-rs, ~/.local/bin/xs-rs,
                            $XSYNC_REMOTE_PATH, then the C++ xs)
      --progress[=WHEN]     the live display; =json writes the suite's NDJSON events
                            to stderr (docs/events.md); =never turns it off
      --install HOST        install this version at HOST:~/.local/bin/xs-rs
      --force               with --install, replace a newer or unknown version
      --no-fallback         fail, rather than run rsync, when the remote has no xs-rs
      --require-pq          refuse a connection without a post-quantum key exchange
                            (or $XSYNC_REQUIRE_PQ=1)
      --server              speak the server side on stdin/stdout";

/// The options `--help` lists, for the man page and completions (plan.md CONTRACT-2); a test
/// checks that the parser takes each one and that `--help` lists it. xs-rs takes rsync's other
/// options too (see the man page's DESCRIPTION).
#[cfg(test)]
const OPTIONS: &[x_docs::Opt] = &[
    x_docs::Opt::flag(Some('a'), "archive", "archive mode"),
    x_docs::Opt::flag(Some('n'), "dry-run", "show what would change and write nothing"),
    x_docs::Opt::value(Some('j'), "jobs", "N", "worker threads (default 4; -jN splits one large file)"),
    x_docs::Opt::flag(Some('z'), "compress", "zstd frames"),
    x_docs::Opt::flag(
        None,
        "no-auto-compress",
        "pushing without -z, never compress (by default a pushing client compresses while the link is slower than compression)",
    ),
    x_docs::Opt::value(Some('e'), "rsh", "COMMAND", "remote shell (or $XSYNC_RSH, $RSYNC_RSH)"),
    x_docs::Opt::value(None, "rsync-path", "P", "remote program (default: xs-rs, ~/.local/bin/xs-rs, $XSYNC_REMOTE_PATH, then the C++ xs)"),
    x_docs::Opt {
        short: None,
        long: Some("progress"),
        value: Some("WHEN"),
        optional: true,
        help: "the live display; =json writes the suite's NDJSON events to stderr (docs/events.md); =never turns it off",
        aliases: &[],
    },
    x_docs::Opt::value(None, "install", "HOST", "install this version at HOST:~/.local/bin/xs-rs"),
    x_docs::Opt::flag(None, "force", "with --install, replace a newer or unknown version"),
    x_docs::Opt::flag(None, "no-fallback", "fail, rather than run rsync, when the remote has no xs-rs"),
    x_docs::Opt::flag(None, "require-pq", "refuse a connection without a post-quantum key exchange (or $XSYNC_REQUIRE_PQ=1)"),
    x_docs::Opt::flag(None, "server", "speak the server side on stdin/stdout"),
];

#[cfg(test)]
mod docs_tests {
    use super::{HELP, OPTIONS};

    /// The man page and completions follow [`OPTIONS`], and the parser and `--help` agree with it.
    #[test]
    fn man_page_and_completions_follow_the_options() {
        for opt in OPTIONS {
            for spelling in opt.spellings("1") {
                let mut args: Vec<std::ffi::OsString> = spelling.iter().map(Into::into).collect();
                args.extend(["src/".into(), "dst/".into()]);
                if let Err(error) = crate::cli::parse(args) {
                    assert!(!error.contains("unknown option") && !error.contains("not supported"), "{spelling:?}: {error}");
                }
            }
            let long = format!("--{}", opt.long.unwrap());
            assert!(HELP.contains(&long) || opt.short.is_some_and(|s| HELP.contains(&format!("-{s} "))), "{long} is not in --help");
        }
        let cmd = x_docs::command(
            "xs-rs",
            "copy files like rsync, faster, over ssh",
            "xs-rs [options] SRC... DEST\n       xs-rs --server",
            OPTIONS,
            Some("SRC... DEST"),
        );
        x_docs::check(cmd, include_str!("../../xs-rs/man/xs-rs.roff"));
    }
}

#[cfg(test)]
mod worker_tests {
    use super::*;

    fn hello_flags(bytes: &[u8]) -> (u64, Vec<u8>) {
        let mut d = Decoder::new(bytes);
        d.raw(MAGIC.len()).unwrap();
        d.var().unwrap();
        d.byte().unwrap();
        let features = d.var().unwrap();
        (features, (0..32).map(|_| d.byte().unwrap()).collect())
    }

    #[test]
    fn a_server_names_every_hello_option_it_would_otherwise_ignore() {
        let mut flags = [false; 32];
        let mut ints = [0i64; 7];
        // What a plain C++ `xs -a` sends: accepted.
        for slot in [0, 2, 4, 5, 6, 7, 8, 9, 28] {
            flags[slot] = true;
        }
        ints[6] = -1;
        assert!(unsupported_options(&flags, &ints).is_empty());
        // Implemented: --delete, -u, -c, --modify-window.
        flags[12] = true;
        flags[15] = true;
        flags[16] = true;
        ints[4] = 2;
        assert!(unsupported_options(&flags, &ints).is_empty());
        flags[22] = true;
        ints[2] = 1 << 20;
        assert_eq!(unsupported_options(&flags, &ints), vec!["--inplace", "--max-size"]);
        // Each slot is the wire option its message names.
        let wire = ["inplace", "omit_dir_times", "omit_link_times", "safe_links"];
        for ((slot, _), name) in UNSUPPORTED_FLAGS.iter().zip(wire) {
            assert_eq!(xs_wire::BOOL_OPTIONS[*slot], name);
        }
        assert_eq!(UNSUPPORTED_INTS.map(|(slot, _)| xs_wire::INT_OPTIONS[slot]), ["max_size", "min_size"]);
        // And the implemented ones map to the options they name.
        let options = options_from_flags(&flags, &ints);
        assert!(options.del && options.update && options.checksum && options.modify_window == 2);
    }

    #[test]
    fn dry_run_is_the_hello_option_in_slot_11_and_asks_for_confirmation() {
        let cli = cli::parse(["-an", "src", "host:dst"].iter().map(OsString::from).collect()).unwrap();
        assert!(cli.options.dry_run);
        let (features, flags) =
            hello_flags(&client_hello(&cli, b'R', &[OsString::from("dst")], client_advertised(&cli.options, cli.verbose, b'R')));
        assert_eq!(flags[11], 1);
        assert_eq!(xs_wire::BOOL_OPTIONS[11], "dry_run");
        // The receiver must confirm it honours the option, and a pushing summary
        // needs its totals.
        assert_ne!(features & feature::DRY_RUN, 0);
        assert_ne!(features & feature::PROGRESS_ACK, 0);
        let flags: [bool; 32] = std::array::from_fn(|i| flags[i] != 0);
        assert!(options_from_flags(&flags, &[0; 7]).dry_run);

        let quiet = cli::parse(["-a", "--dry-run", "-q", "src", "host:dst"].iter().map(OsString::from).collect()).unwrap();
        assert!(quiet.options.dry_run);
        let advertised = client_advertised(&quiet.options, quiet.verbose, b'R');
        assert_ne!(advertised & feature::DRY_RUN, 0);
        assert_eq!(advertised & feature::PROGRESS_ACK, 0, "-q prints no summary, so needs no totals");

        let real = cli::parse(["-a", "src", "host:dst"].iter().map(OsString::from).collect()).unwrap();
        let (features, flags) = hello_flags(&client_hello(
            &real,
            b'R',
            &[OsString::from("dst")],
            client_advertised(&real.options, real.verbose, b'R'),
        ));
        assert_eq!(flags[11], 0);
        assert_eq!(features & (feature::DRY_RUN | feature::PROGRESS_ACK), 0);
        // A pull's dry run is decided here, the receiver: nothing to confirm.
        assert_eq!(client_advertised(&cli.options, cli.verbose, b'S') & feature::PROGRESS_ACK, 0);
        assert_ne!(SUPPORTED & feature::DRY_RUN, 0, "a server confirms it");
    }

    #[test]
    fn the_client_hello_carries_jobs_in_the_cpp_int_slot() {
        let cli = cli::parse(
            ["-a", "--jobs=3", "src", "dst"].iter().map(OsString::from).collect(),
        )
        .unwrap();
        let bytes = client_hello(&cli, b'R', &[OsString::from("dst")], client_advertised(&cli.options, cli.verbose, b'R'));
        let mut d = Decoder::new(&bytes);
        assert_eq!(d.raw(MAGIC.len()).unwrap(), MAGIC);
        assert_eq!(d.var().unwrap(), VERSION);
        assert_eq!(d.byte().unwrap(), b'R');
        let _features = d.var().unwrap();
        for _ in 0..32 {
            d.byte().unwrap();
        }
        let ints: Vec<i64> = (0..7).map(|_| d.svar().unwrap()).collect();
        assert_eq!(ints, vec![cli.verbose, cli.options.compress_level, 0, 0, 0, 3, -1]);
    }

    #[test]
    fn partial_sets_the_wire_option_and_whole_file_withdraws_resume() {
        let cli = cli::parse(["-a", "-P", "src", "dst"].iter().map(OsString::from).collect()).unwrap();
        assert!(cli.options.partial && cli.progress == Some(true));
        let advertised = client_advertised(&cli.options, cli.verbose, b'R');
        assert_ne!(advertised & feature::RESUME, 0);
        let bytes = client_hello(&cli, b'R', &[OsString::from("dst")], client_advertised(&cli.options, cli.verbose, b'R'));
        let mut d = Decoder::new(&bytes);
        d.raw(MAGIC.len()).unwrap();
        d.var().unwrap();
        d.byte().unwrap();
        d.var().unwrap();
        let flags: Vec<u8> = (0..32).map(|_| d.byte().unwrap()).collect();
        assert_eq!(flags[27], 1, "the partial option is the 28th HELLO byte");
        let cli = cli::parse(["-a", "--whole-file", "src", "dst"].iter().map(OsString::from).collect()).unwrap();
        assert_eq!(client_advertised(&cli.options, cli.verbose, b'R') & feature::RESUME, 0);
    }

    #[test]
    fn a_zero_jobs_hello_matches_the_default_the_cpp_sends() {
        let cli = cli::parse(["-a", "src", "dst"].iter().map(OsString::from).collect()).unwrap();
        let bytes = client_hello(&cli, b'R', &[OsString::from("dst")], client_advertised(&cli.options, cli.verbose, b'R'));
        let mut d = Decoder::new(&bytes);
        d.raw(MAGIC.len()).unwrap();
        d.var().unwrap();
        d.byte().unwrap();
        d.var().unwrap();
        for _ in 0..32 {
            d.byte().unwrap();
        }
        let ints: Vec<i64> = (0..7).map(|_| d.svar().unwrap()).collect();
        assert_eq!(ints[5], 0);
    }
}

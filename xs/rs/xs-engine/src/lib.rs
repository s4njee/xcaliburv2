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
pub mod inbox;
mod context;
mod acls;
mod attributes;
mod buffers;
mod charset;
mod ciphers;
mod cli;
mod compression;
mod config;
mod defaults;
mod delta;
mod device;
mod disk_image;
mod download;
mod job_display;
mod direct;
mod direct_secret;
mod errors;
mod extra_options;
mod fake_super;
mod fallback;
mod ffi;
mod filter;
mod idmap;
mod journal;
mod listing;
mod logfile;
mod order;
mod output;
mod parallel;
mod perms;
mod progress;
mod protocol;
mod receiver_sandbox;
mod registry;
mod relay;
mod release;
mod remote_glob;
mod resume;
mod rsync_options;
mod s3;
mod scan;
mod remote;
mod source_guard;
mod signals;
mod sparse;
mod transfer;
mod transport;
mod watch;
mod xattr;

use std::ffi::{OsStr, OsString};
use std::io::{self, BufReader, BufWriter, IsTerminal, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::net::UnixDatagram;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use x_hosts::Transport as HostTransport;

use xs_wire::config::Config;
use xs_wire::io_control::{ActivityReader, IoControl, Watchdog};
use xs_wire::{Decoder, Encoder, Frame};

use crate::config::read_configuration;
use crate::protocol::{feature, frame_type, msg_kind, Options};
use crate::transfer::{run_receiver, run_sender, DataIn, DataOut, DataOutputs};

pub use crate::transfer::DataLaneLimit;

/// Data streams (`feature::DATA_STREAMS`) beside the protocol stream, for a transport that carries
/// several (xs-helper over iroh). A server gets them from the transport that started it:
/// XS_DATA_OUT_FDS lists descriptors to send DATA on, XS_DATA_IN_FDS ones to receive it from. A client
/// asks for N of each with XS_DATA_STREAMS=N; it makes the pipes and hands its remote shell the far
/// ends as XS_HELPER_SEND_FDS (what the shell reads and sends) and XS_HELPER_RECV_FDS (what it fills).
#[derive(Default)]
pub(crate) struct DataStreams {
    out: Vec<std::fs::File>,
    input: Vec<std::fs::File>,
    limit: Option<DataLaneLimit>,
    /// A client's far ends, for its remote shell; closed here once the shell has them.
    peer_send: Vec<std::fs::File>,
    peer_recv: Vec<std::fs::File>,
    peer_limit: Option<std::fs::File>,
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
        Self::make_client(count.min(64))
    }

    fn make_client(count: usize) -> io::Result<()> {
        if count == 0 {
            return Ok(());
        }
        let mut streams = DataStreams::default();
        for _ in 0..count {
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

    fn for_xsh(cli: &cli::Cli, list_only: bool) -> io::Result<()> {
        if list_only {
            return Ok(());
        }
        let count = cli.xsh_lanes.unwrap_or_else(|| {
            if cli.options.dry_run { 0 } else { parallel::sender_jobs(cli.options.jobs).min(16) }
        });
        Self::make_client(count)?;
        if cli.xsh_lanes.is_some() || count < 2 || !cli.options.pushing {
            return Ok(());
        }

        let (mut updates, writer) = ffi::make_pipe()?;
        let limit = DataLaneLimit::default();
        let engine_limit = limit.clone();
        std::thread::Builder::new().name("xsh-lane-limit".into()).spawn(move || {
            let mut counts = [0; 16];
            loop {
                let n = match updates.read(&mut counts) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                for &active in &counts[..n] {
                    if let Some(active) = std::num::NonZeroUsize::new(usize::from(active))
                        .filter(|active| active.get() <= count)
                    {
                        limit.set(active);
                    }
                }
            }
        })?;
        run_data_streams(|streams| {
            let streams = streams.as_mut().expect("xsh data pipes already created");
            streams.limit = Some(engine_limit);
            streams.peer_limit = Some(writer);
        });
        Ok(())
    }

    /// The remote shell's environment and inherited descriptors, set on its command before spawn.
    fn hand_to(command: &mut Command) -> io::Result<()> {
        use std::os::unix::io::AsRawFd;
        use std::os::unix::process::CommandExt;
        run_data_streams(|streams| {
            let Some(streams) = streams.as_ref() else {
                return Ok(());
            };
            let join = |files: &[std::fs::File]| -> String {
                files.iter().map(|f| f.as_raw_fd().to_string()).collect::<Vec<_>>().join(",")
            };
            command.env("XS_HELPER_SEND_FDS", join(&streams.peer_send));
            command.env("XS_HELPER_RECV_FDS", join(&streams.peer_recv));
            if let Some(limit) = &streams.peer_limit {
                command.env("XS_XSH_LANE_LIMIT_FD", limit.as_raw_fd().to_string());
            }
            let fds: Vec<_> = streams.peer_send.iter().chain(&streams.peer_recv)
                .chain(streams.peer_limit.iter()).map(AsRawFd::as_raw_fd).collect();
            // SAFETY: the child only calls fcntl on descriptors the parent keeps open until spawn returns.
            unsafe { command.pre_exec(move || fds.iter().try_for_each(|&fd| ffi::inheritable(fd, true))); }
            Ok(())
        })
    }

    /// After the shell started: its ends are its own now.
    fn close_peer_ends() {
        run_data_streams(|streams| {
            if let Some(streams) = streams.as_mut() {
                streams.peer_send.clear();
                streams.peer_recv.clear();
                streams.peer_limit = None;
            }
        });
    }
}

const VERSION: u64 = 4;
const MAGIC: &[u8; 6] = b"XSYNC\x01";
const SUPPORTED: u64 = feature::CORE
    | feature::ZSTD
    | feature::IDMAP
    | feature::SAFE_LINKS
    | feature::IO_CONTROL
    | feature::DIR_CHILDREN
    | feature::PRUNE_EMPTY
    | feature::COMPRESS_POLICY
    | feature::CHOWN
    | feature::OUTPUT
    | feature::DIR_OUTPUT
    | feature::HLINK
    | feature::RESUME
    | feature::DELTA
    | feature::DELTA_SEED
    | feature::FILTERS
    | feature::MERGE_FILTERS
    | feature::CVS_FILTERS
    | feature::RELATIVE
    | feature::FILES_FROM
    | feature::XATTRS
    | feature::XATTR_STREAM
    | acls::FEATURES
    | if ffi::HAS_CRTIMES { feature::CRTIMES } else { 0 }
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
    | feature::TOTALS
    | feature::COPY_DIRLINKS
    | feature::COPY_UNSAFE_LINKS
    | feature::KEEP_DIRLINKS
    | feature::LAYOUT
    | feature::LINK_DEST
    | feature::REMOVE_SOURCE
    | feature::OPTIONS;

/// Whether the peer must hear the destination layout options (`feature::LAYOUT`): a receiving
/// peer each of them, a sending one `--append`, whose prefix it trusts or checks.
fn layout_wanted(options: &Options, role: u8) -> bool {
    options.append != 0
        || (role == b'R'
            && (options.temp_dir.is_some()
                || options.partial_dir.is_some()
                || options.delay_updates
                || options.backup
                || options.alt_dest > 1))
}

/// `--link-dest`'s directories go to a receiving peer in the C++'s LINKDEST_CONFIG frame,
/// whichever of the three options names them; `--compare-dest` and `--copy-dest` add the
/// layout bit, which says which.
fn alt_dest_wanted(options: &Options, role: u8) -> bool {
    role == b'R' && options.alt_dest != 0
}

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
        features |= feature::DIRECT_TCP | feature::DIRECT_KEYS_V2;
    }
    // Asked only by a client copying between two hosts (relay.rs), of the receiving one.
    features &= !(feature::DIRECT_RELAY | feature::TOTALS);
    if !options.compress {
        features &= !feature::COMPRESS_POLICY;
    }
    if !options.ownership.requested() {
        features &= !feature::CHOWN;
    }
    if !options.output_enabled() {
        features &= !feature::OUTPUT;
        if !options.mkpath || role != b'R' {
            features &= !feature::DIR_OUTPUT;
        }
    }
    if !options.prune_empty {
        features &= !feature::PRUNE_EMPTY;
    }
    if !options.hard_links {
        features &= !feature::HLINK;
    }
    if options.whole_file {
        features &= !(feature::RESUME | feature::DELTA | feature::DELTA_SEED);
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
    if !options.crtimes {
        features &= !feature::CRTIMES;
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
    // The symlink options too: -k and --copy-unsafe-links change what a sender lists, -K
    // what a receiver keeps. (--munge-links is this side's alone, as rsync's is.)
    if !options.copy_dirlinks || role != b'S' {
        features &= !feature::COPY_DIRLINKS;
    }
    if !options.copy_unsafe_links || role != b'S' {
        features &= !feature::COPY_UNSAFE_LINKS;
    }
    if !options.keep_dirlinks || role != b'R' {
        features &= !feature::KEEP_DIRLINKS;
    }
    if !layout_wanted(options, role) {
        features &= !feature::LAYOUT;
    }
    if !alt_dest_wanted(options, role) {
        features &= !feature::LINK_DEST;
    }
    // Both ends act on it, whichever sends.
    if !options.remove_source {
        features &= !feature::REMOVE_SOURCE;
    }
    if extra_options::for_peer(options, role).is_empty() {
        features &= !feature::OPTIONS;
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
        if cli.options.inplace {
            return Err("--inplace needs a filesystem destination".into());
        }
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
    | feature::FILES_FROM
    | feature::OPTIONS;

/// The first attribute option the client asked for that the negotiated set lacks.
fn missing_attribute_feature(options: &Options, features: u64, role: u8) -> Option<&'static str> {
    if let Some(name) = extra_options::first_missing(options, role).filter(|_| features & feature::OPTIONS == 0) {
        Some(name)
    } else if options.executability && !options.perms && features & feature::EXECUTABILITY == 0 {
        Some("--executability")
    } else if options.atimes > 0 && features & feature::ATIMES == 0 {
        Some("--atimes")
    } else if options.crtimes && features & feature::CRTIMES == 0 {
        Some("--crtimes")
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
    } else if options.safe_links && features & feature::SAFE_LINKS == 0 {
        Some("--safe-links")
    } else if options.copy_dirlinks && role == b'S' && features & feature::COPY_DIRLINKS == 0 {
        Some("--copy-dirlinks")
    } else if options.copy_unsafe_links && role == b'S' && features & feature::COPY_UNSAFE_LINKS == 0 {
        Some("--copy-unsafe-links")
    } else if options.remove_source && features & feature::REMOVE_SOURCE == 0 {
        Some("--remove-source-files")
    } else if alt_dest_wanted(options, role)
        && (features & feature::LINK_DEST == 0 || (options.alt_dest > 1 && features & feature::LAYOUT == 0))
    {
        Some(["--link-dest", "--compare-dest", "--copy-dest"][usize::from(options.alt_dest - 1)])
    } else if layout_wanted(options, role) && features & feature::LAYOUT == 0 {
        Some(if options.append == 2 {
            "--append-verify"
        } else if options.append != 0 {
            "--append"
        } else if options.partial_dir.is_some() {
            "--partial-dir"
        } else if options.delay_updates {
            "--delay-updates"
        } else if options.backup {
            "--backup"
        } else {
            "--temp-dir"
        })
    } else if options.keep_dirlinks && role == b'R' && features & feature::KEEP_DIRLINKS == 0 {
        Some("--keep-dirlinks")
    } else if options.mkpath && role == b'R' && features & feature::DIR_OUTPUT == 0 {
        Some("--mkpath")
    } else {
        None
    }
}

struct Hello {
    role: u8,
    features: u64,
    options: Options,
    paths: Vec<Vec<u8>>,
}

fn options_from_flags(flags: &[bool; 32], ints: &[i64; 7]) -> Options {
    Options {
        recursive: flags[0],
        dir_requested: flags[1],
        links: flags[2],
        copy_links: flags[3],
        safe_links: flags[31],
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
        inplace: flags[22],
        omit_dir_times: flags[23],
        omit_link_times: flags[24],
        ignore_errors: flags[30],
        max_size: ints[2],
        min_size: ints[3],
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
            Hello { role, features: 0, options: Options::default(), paths: Vec::new() },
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
        paths.push(protocol::path_field(&mut d, protocol::MAX_PATH_BYTES)?.to_vec());
    }
    let mut layout = None;
    if features & feature::LAYOUT != 0 {
        let temp_dir = protocol::path_field(&mut d, protocol::MAX_PATH_BYTES)?.to_vec();
        let partial_dir = protocol::path_field(&mut d, protocol::MAX_PATH_BYTES)?.to_vec();
        let flags = d.var().map_err(protocol::decode_err)?;
        // -b: its directory and suffix follow.
        let backup = if flags & 32 != 0 {
            let dir = protocol::path_field(&mut d, protocol::MAX_PATH_BYTES)?.to_vec();
            let suffix = protocol::path_field(&mut d, protocol::MAX_PATH_BYTES)?.to_vec();
            Some((dir, suffix))
        } else {
            None
        };
        layout = Some((temp_dir, partial_dir, flags, backup));
    }
    if !d.is_empty() {
        return protocol::bad("protocol error: trailing hello");
    }
    let mut options = options_from_flags(&flags, &ints);
    if let Some((temp_dir, partial_dir, flags, backup)) = layout {
        if let Some((dir, suffix)) = backup {
            if suffix.contains(&b'/') || (dir.is_empty() && suffix.is_empty()) {
                return protocol::bad("protocol error: bad backup suffix");
            }
            options.backup = true;
            options.backup_dir = (!dir.is_empty()).then(|| std::path::PathBuf::from(OsString::from_vec(dir)));
            options.backup_suffix = suffix;
        }
        options.temp_dir = (!temp_dir.is_empty()).then(|| std::path::PathBuf::from(OsString::from_vec(temp_dir)));
        options.partial_dir = (!partial_dir.is_empty()).then_some(partial_dir);
        options.delay_updates = flags & 1 != 0;
        options.append = if flags & 4 != 0 { 2 } else { u8::from(flags & 2 != 0) };
        // With LINKDEST_CONFIG's directories: --compare-dest or --copy-dest, not --link-dest.
        options.alt_dest = if flags & 16 != 0 { 3 } else { 2 * u8::from(flags & 8 != 0) };
    }
    options.filters = filters;
    Ok((version, Hello { role, features, options, paths }))
}

fn write_message(output: &mut impl Write, kind: u8, code: u64, text: &str) -> io::Result<()> {
    let message = xs_wire::Message { kind, code, text: text.to_string() };
    xs_wire::write_frame(output, frame_type::MSG, &message.encode())
}

fn remote_sources(writer: &mut impl Write, paths: &[Vec<u8>], expand_globs: bool) -> io::Result<Vec<OsString>> {
    let mut sources = Vec::with_capacity(paths.len());
    let mut remaining = remote_glob::MATCH_BUDGET;
    for original in paths {
        let path = OsString::from_vec(cli::expand_home(original));
        if !expand_globs || !remote_glob::has_pattern(original) {
            remaining = remaining.saturating_sub(remote_glob::charge(&path));
            sources.push(path);
            continue;
        }
        // Keep metacharacters in the user's home directory literal, even when the requested suffix is a pattern.
        let (root, pattern) = if original.starts_with(b"~/") && path.as_bytes() != original {
            (&path.as_bytes()[..path.as_bytes().len() - original.len() + 1], &original[1..])
        } else {
            (&b""[..], original.as_slice())
        };
        let error = match remote_glob::expand(root, pattern, remaining) {
            Ok(matched) if !matched.is_empty() => {
                remaining -= matched.iter().map(|item| remote_glob::charge(item)).sum::<usize>();
                sources.extend(matched);
                continue;
            }
            Ok(_) => "No such file or directory (no matches)".into(),
            Err(error) => errors::describe(&error),
        };
        let text = format!("remote source pattern \"{}\": {error}", path.to_string_lossy());
        write_message(writer, msg_kind::ERROR, errors::PARTIAL as u64, &text)?;
        errors::record(errors::PARTIAL);
    }
    Ok(sources)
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

/// Direct offers are read straight into protected storage. Enable read-ahead only
/// after setup so the buffered reader never makes a second copy of the offer key.
struct WireInput<R> {
    reader: BufReader<R>,
    setup: bool,
}

impl<R: Read> WireInput<R> {
    fn new(reader: R, capacity: usize, setup: bool) -> Self {
        Self { reader: BufReader::with_capacity(capacity, reader), setup }
    }

    fn finish_setup(&mut self) {
        self.setup = false;
    }

    fn buffer(&self) -> &[u8] {
        self.reader.buffer()
    }
}

impl<R: Read> Read for WireInput<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.setup {
            self.reader.get_mut().read(buffer)
        } else {
            self.reader.read(buffer)
        }
    }
}

/// What a server's own command line says (`-M`, `--rsync-path="xs-rs --fake-super"`, or a
/// wrapper on the far host) that its client's HELLO does not.
const SERVER_OPTIONS: &[&str] = &[
    "local-peer",
    "object-store",
    "receiver-sandbox",
    "chown",
    "chmod",
    "usermap",
    "groupmap",
    "super",
    "no-super",
    "fake-super",
    "no-fake-super",
    "munge-links",
    "no-munge-links",
    "open-noatime",
    "no-open-noatime",
    "fsync",
    "no-fsync",
    "temp-dir",
    "iconv",
    "no-iconv",
    "log-file",
    "log-file-format",
    "outbuf",
    "stderr",
    "msgs2stderr",
    "max-alloc",
    "ignore-errors",
    "force",
    "quiet",
    "verbose",
    "motd",
    "no-motd",
    "secluded-args",
    "numeric-ids",
    "blocking-io",
];

/// The first option on a server's command line that it would have to ignore.
fn unheard_server_option(cli: &cli::Cli) -> Option<&str> {
    cli.named.iter().map(String::as_str).find(|name| !SERVER_OPTIONS.contains(name) && !rsync_options::NO_EFFECT.contains(name))
}

fn apply_server_options(options: &mut Options, own: &Options) {
    options.ownership = own.ownership.clone();
    options.super_user = own.super_user;
    options.fake_super = own.fake_super;
    options.munge_links = own.munge_links;
    options.iconv = own.iconv.clone();
    options.ignore_errors |= own.ignore_errors;
    options.force |= own.force;
    options.numeric_ids |= own.numeric_ids;
    if own.temp_dir.is_some() {
        options.temp_dir = own.temp_dir.clone();
    }
    options.log_format = own.log_format.clone();
}

fn server<R: Read, W: Write + Send + 'static>(
    reader: &mut WireInput<R>,
    mut writer: BufWriter<W>,
    server_options: &Options,
    control: Arc<IoControl>,
    allow_ssh_direct: bool,
    sandbox_root: Option<&std::path::Path>,
) -> io::Result<i32> {
    // Joining a new user namespace requires a single-threaded receiver.
    let _watchdog = sandbox_root.is_none().then(|| Watchdog::spawn(control.clone()));
    let mut input = ActivityReader::new(reader, control.clone());
    let Some(frame) = xs_wire::frame::read_frame_with_limit(&mut input, protocol::frame_limit(frame_type::HELLO, 0))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
    else {
        return Ok(2);
    };
    if frame.kind != frame_type::HELLO {
        write_message(&mut writer, msg_kind::FATAL, 2, "protocol error: expected HELLO")?;
        writer.flush()?;
        return Ok(2);
    }
    let (version, mut hello) = read_hello(&frame.payload)?;
    apply_server_options(&mut hello.options, server_options);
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
    if sandbox_root.is_some() && (hello.role != b'R' || hello.paths.len() != 1) {
        write_message(&mut writer, msg_kind::FATAL, 4, "receiver sandbox requires exactly one destination and a receiving peer")?;
        writer.flush()?;
        return Ok(4);
    }
    let mut supported = if DataStreams::available() { SUPPORTED | feature::DATA_STREAMS } else { SUPPORTED };
    supported |= ciphers::feature_bit() | feature::DIRECT_KEYS_V2;
    if allow_ssh_direct && direct::server_address().is_some() {
        // `--direct` (F9) needs the address the client reached this server at.
        supported |= feature::DIRECT_TCP;
    }
    if server_options.object_store {
        // F12: what a bucket can keep, and nothing else.
        supported = transfer::objstore::FEATURES;
    }
    if sandbox_root.is_some() {
        // The host-side destination registry is outside the confined tree.
        supported &= !(feature::JOURNAL | feature::DEST_INDEX | feature::WRITE_DEVICES);
    }
    let mut features = hello.features & supported;
    if features & feature::DELTA == 0 {
        features &= !feature::DELTA_SEED;
    }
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
    hello.options.crtimes = features & feature::CRTIMES != 0;
    hello.options.open_noatime = features & feature::OPEN_NOATIME != 0 || server_options.open_noatime;
    hello.options.fsync = features & feature::FSYNC != 0 || server_options.fsync;
    hello.options.preallocate = features & feature::PREALLOCATE != 0;
    hello.options.copy_devices = features & feature::COPY_DEVICES != 0;
    hello.options.write_devices = features & feature::WRITE_DEVICES != 0;
    hello.options.copy_dirlinks = features & feature::COPY_DIRLINKS != 0;
    hello.options.copy_unsafe_links = features & feature::COPY_UNSAFE_LINKS != 0;
    hello.options.keep_dirlinks = features & feature::KEEP_DIRLINKS != 0;
    hello.options.all_types = features & feature::ALL_TYPES != 0;
    // As the C++ server keeps its own: rules given on the server's command line (an
    // explicitly configured --rsync-path), since the client's never travel.
    hello.options.chmod_rules = server_options.chmod_rules.clone();
    hello.options.am_server = true;
    hello.options.local_run = server_options.local_peer;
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
    if let Some(charset) = hello.options.iconv.take() {
        let charset = charset::resolve(&charset);
        if let Err(text) = charset::check(&charset) {
            write_message(&mut writer, msg_kind::FATAL, 4, &text)?;
            writer.flush()?;
            return Ok(4);
        }
        hello.options.iconv = Some(charset);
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
    let dest = (hello.role == b'R').then(|| {
        cli::expand_home(hello.paths.first().map_or(b".".as_slice(), Vec::as_slice))
    });
    let sandbox = if let Some(root) = sandbox_root {
        match receiver_sandbox::prepare(root, dest.as_deref().expect("validated sandbox receiver")) {
            Ok(prepared) => Some(prepared),
            Err(error) => {
                write_message(&mut writer, msg_kind::FATAL, 4, &format!("cannot enter receiver sandbox: {error}"))?;
                writer.flush()?;
                return Ok(4);
            }
        }
    } else {
        None
    };
    let mut direct_streams = direct::Streams::default();
    if !list_only && features & feature::DIRECT_TCP != 0 {
        direct_streams = serve_direct(&mut input, &mut writer, features, control.keepalive_enabled(), hello.role == b'S')?;
    } else if !list_only && features & feature::DIRECT_RELAY != 0 {
        direct_streams = connect_for_relay(&mut input, &mut writer, features, control.keepalive_enabled(), hello.role == b'S')?;
    }
    input.get_mut().finish_setup();

    if server_options.object_store {
        let Some(url) = hello.paths.first().filter(|_| hello.paths.len() == 1) else {
            write_message(&mut writer, msg_kind::FATAL, 1, "an object store serves one s3:// address")?;
            writer.flush()?;
            return Ok(1);
        };
        if hello.role == b'R' && hello.options.inplace {
            write_message(&mut writer, msg_kind::FATAL, 4, "--inplace needs a filesystem destination")?;
            writer.flush()?;
            return Ok(4);
        }
        return if hello.role == b'R' {
            transfer::objstore::receive(&mut input, writer, &hello.options, features, url, control)
        } else {
            transfer::objstore::send(&mut input, writer, &hello.options, features, url, control)
        };
    }
    if list_only {
        let sources = remote_sources(&mut writer, &hello.paths, !server_options.local_peer)?;
        listing::serve(writer, &sources, &hello.options, features, control)
    } else if let Some(dest) = dest {
        let dest = if let Some(sandbox) = sandbox {
            match sandbox.enter() {
                Ok((inside, namespace)) => {
                    hello.options.receiver_namespace = Some(namespace);
                    hello.options.numeric_ids = true;
                    inside
                }
                Err(error) => {
                    write_message(&mut writer, msg_kind::FATAL, 4, &format!("cannot enter receiver sandbox: {error}"))?;
                    writer.flush()?;
                    return Ok(4);
                }
            }
        } else {
            dest
        };
        let _sandbox_watchdog = sandbox_root.is_some().then(|| {
            signals::install(true);
            Watchdog::spawn(control.clone())
        });
        // -M--log-file: this side's items, beside what the client prints.
        logfile::line("receiving file list");
        let mut log = logfile::active().then(|| {
            let mut log = output::Output::new(&hello.options, 0);
            log.serve_log(std::path::Path::new(OsStr::from_bytes(&dest)));
            log
        });
        let result = run_receiver(
            &mut input,
            writer,
            &hello.options,
            features,
            &dest,
            control,
            log.as_mut(),
            data_streams(direct_streams, features).1,
        );
        if let Some(mut log) = log {
            log.flush();
            logfile::totals("");
        }
        result
    } else {
        let sources = remote_sources(&mut writer, &hello.paths, !server_options.local_peer)?;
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
fn data_streams(direct: direct::Streams, features: u64) -> (DataOutputs, Vec<DataIn>) {
    if !direct.writers.is_empty() || !direct.readers.is_empty() {
        // Counted as the ssh pipe is, so --stats and the rate cover the file data too.
        let out = direct.writers.into_iter().map(|writer| Box::new(progress::Counted(writer)) as DataOut).collect();
        return (
            DataOutputs { writers: out, limit: None },
            direct.readers.into_iter().map(|reader| DataIn::Sealed(progress::Counted(reader))).collect(),
        );
    }
    if features & feature::DATA_STREAMS == 0 {
        return (DataOutputs::default(), Vec::new());
    }
    let pipes = DataStreams::take();
    let out = pipes.out.into_iter().map(|file| Box::new(progress::Counted(file)) as DataOut).collect();
    let input = pipes.input.into_iter().map(|file| DataIn::Pipe(progress::Counted(file))).collect();
    (DataOutputs { writers: out, limit: pipes.limit }, input)
}

/// `--direct` (F9) on the server, after the configuration frames: listen where the client
/// reached this host, offer that and a fresh key inside ssh, then learn from the client
/// whether every connection came up. Declining (no address, the port taken) is an offer
/// with port 0; either way the transfer goes on.
fn serve_direct<R: Read, W: Write>(
    input: &mut R,
    writer: &mut BufWriter<W>,
    features: u64,
    keepalive: bool,
    sending: bool,
) -> io::Result<direct::Streams> {
    let Some((kind, payload)) = direct::read_handshake(input, keepalive, features)? else {
        return protocol::bad("connection closed before the direct request");
    };
    if kind != frame_type::DIRECT_REQUEST {
        return protocol::bad("protocol error: expected a direct request");
    }
    let (streams, port) = direct::decode_request(payload.as_ref())?;
    let suite = direct::Suite::from_features(features);
    let listening = match direct::server_address() {
        Some(address) => match direct::listen(address, port, streams, suite) {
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
    let listening = match listening {
        Some((listening, offer)) => {
            offer.write(writer, None)?;
            Some(listening)
        }
        None => {
            direct::Offer::declined().write(writer, None)?;
            None
        }
    };
    let Some((kind, payload)) = direct::read_handshake(input, keepalive, features)? else {
        return protocol::bad("connection closed before the direct connections were settled");
    };
    let payload = payload.as_ref();
    if kind != frame_type::DIRECT_DONE || payload.len() != 1 || payload[0] > 1 {
        return protocol::bad("protocol error: malformed direct result");
    }
    let client_ok = payload[0] == 1;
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
    let Some((kind, payload)) = direct::read_handshake(input, keepalive, features)? else {
        return protocol::bad("connection closed before the direct offer");
    };
    if kind != frame_type::DIRECT_CONNECT || payload.as_ref().len() < 4 {
        return protocol::bad("protocol error: expected the sending host's direct offer");
    }
    let streams = u32::from_be_bytes(payload.as_ref()[..4].try_into().unwrap());
    if streams == 0 || streams > direct::MAX_STREAMS {
        return protocol::bad("protocol error: bad direct stream count");
    }
    let offer = direct::Offer::decode(&payload.as_ref()[4..])?;
    drop(payload);
    let suite = direct::Suite::from_features(features);
    let port = offer.port;
    let result = match offer.address {
        Some(address) if port != 0 => direct::connect(offer, streams, sending, suite).map_err(|error| {
            format!("no connection to {}: {}", std::net::SocketAddr::new(address, port), errors::describe(&error))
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
    let streams = direct::streams(cli.options.jobs);
    xs_wire::write_frame(output, frame_type::DIRECT_REQUEST, &direct::encode_request(streams, cli.options.direct_port))?;
    output.flush()?;
    let Some((kind, payload)) = direct::read_handshake(input, keepalive, features)? else {
        return protocol::bad("connection closed before the direct offer");
    };
    if kind == frame_type::MSG {
        return Ok(Err(xs_wire::Message::decode(payload.as_ref()).map_err(protocol::decode_err)?));
    }
    if kind != frame_type::DIRECT_OFFER {
        return protocol::bad("protocol error: expected a direct offer");
    }
    let offer = direct::Offer::decode(payload.as_ref())?;
    drop(payload);
    let address = offer.address;
    let port = offer.port;
    let suite = direct::Suite::from_features(features);
    let result = match address {
        Some(address) if port != 0 => direct::connect(offer, streams, sending, suite).map_err(|error| {
            format!("no connection to {}: {}", std::net::SocketAddr::new(address, port), errors::describe(&error))
        }),
        _ => Err("the server cannot listen for it".to_string()),
    };
    xs_wire::write_frame(output, frame_type::DIRECT_DONE, &[u8::from(result.is_ok())])?;
    output.flush()?;
    match result {
        Ok(direct_streams) => {
            if cli.verbose > 1 {
                eprintln!(
                    "xs-rs: --direct: file data on {streams} TCP connections to {} ({})",
                    address.map_or_else(String::new, |a| a.to_string()),
                    suite.name(),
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
        o.inplace,
        o.omit_dir_times,
        o.omit_link_times,
        o.numeric_ids,
        o.itemize_level > 0 || o.out_format_set || o.log_format.is_some(),
        o.partial,
        false,
        false,
        o.ignore_errors,
        o.safe_links,
    ];
    for flag in flags {
        e.byte(flag as u8);
    }
    // The level the server sees: -i counts as -v for the "created directory" line, which
    // -q keeps out of the log too unless this side writes the directory itself.
    let verbose = if o.announce_created && cli.verbose >= 0 { cli.verbose.max(1) } else { cli.verbose };
    for value in [verbose, o.compress_level, o.max_size, o.min_size, o.modify_window, o.jobs, o.max_delete] {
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
    if features & feature::LAYOUT != 0 {
        e.str(o.temp_dir.as_deref().map_or(&b""[..], |dir| dir.as_os_str().as_bytes()));
        e.str(o.partial_dir.as_deref().unwrap_or_default());
        let alt = match o.alt_dest {
            2 => 8,
            3 => 16,
            _ => 0,
        };
        let backup = if o.backup { 32 } else { 0 };
        e.var(u64::from(o.delay_updates) | if o.append == 2 { 4 } else { u64::from(o.append != 0) << 1 } | alt | backup);
        if o.backup {
            e.str(o.backup_dir.as_deref().map_or(&b""[..], |dir| dir.as_os_str().as_bytes()));
            e.str(&o.backup_suffix);
        }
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

fn xsh_command(host: &[u8], cli: &cli::Cli, automatic: bool) -> Command {
    let beside = std::env::current_exe().ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("xsh")))
        .filter(|path| path.is_file());
    let program = std::env::var_os("XS_XSH_BIN")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .or(beside)
        .unwrap_or_else(|| "xsh".into());
    let mut command = Command::new(program);
    command.arg("__xs_connect").env("XS_XSH_REPORT_VERSION", "2").env("XS_XSH_PATH_UPDATES", "1");
    command.env_remove("XS_XSH_ADAPTIVE").env_remove("XS_XSH_LANE_LIMIT_FD");
    let direction = if cli.options.pushing { "push" } else { "pull" };
    command.env("XS_XSH_DIRECTION", direction);
    if cli.xsh_lanes.is_none() {
        command.env("XS_XSH_ADAPTIVE", direction);
    }
    if automatic {
        command.arg("--auto");
    }
    if cli.progress_mode == progress::Mode::Json {
        command.arg("--json");
    } else if cli.verbose > 0 {
        command.arg("--verbose");
    }
    command.arg("--").arg(OsStr::from_bytes(host));
    command
}

pub use api::{Cancel, Message, Report, Stream, Transfer};
pub use transport::{TransportInfo, TransportKind, XshInfo};

/// Snapshot process settings used by the server before the caller starts threads.
pub fn prepare_server() {
    buffers::limit_arenas();
    ffi::current_umask();
}

/// Serve one authenticated peer on a full-duplex stream supplied by the caller.
/// Each session has its own engine state. Dropping the other end unblocks I/O.
pub fn serve_stream(
    socket: std::os::unix::net::UnixStream,
    on_message: impl Fn(Message) + Send + Sync + 'static,
) -> io::Result<i32> {
    serve_stream_with_lanes(socket, Vec::new(), on_message)
}

/// Serve one peer with transport-provided lanes. Each pair is the output and input
/// for one lane. These carry DATA only when both sides advertise DATA_STREAMS.
pub fn serve_stream_with_lanes(
    socket: std::os::unix::net::UnixStream,
    lanes: Vec<(std::fs::File, std::fs::File)>,
    on_message: impl Fn(Message) + Send + Sync + 'static,
) -> io::Result<i32> {
    serve_stream_with_data(socket, lanes, None, on_message)
}

/// Serve a peer whose transport opens lanes during the transfer.
/// `limit` makes only the first lane selectable until the transport enables more.
/// The transport owns the lifetime of all supplied pipes, including EOF on unused inputs.
pub fn serve_stream_with_lane_limit(
    socket: std::os::unix::net::UnixStream,
    lanes: Vec<(std::fs::File, std::fs::File)>,
    limit: DataLaneLimit,
    on_message: impl Fn(Message) + Send + Sync + 'static,
) -> io::Result<i32> {
    serve_stream_with_data(socket, lanes, Some(limit), on_message)
}

fn serve_stream_with_data(
    socket: std::os::unix::net::UnixStream,
    lanes: Vec<(std::fs::File, std::fs::File)>,
    limit: Option<DataLaneLimit>,
    on_message: impl Fn(Message) + Send + Sync + 'static,
) -> io::Result<i32> {
    let mut state = context::Context::new(Some(Arc::new(on_message)), true);
    state.peer_diagnostics = Some(Default::default());
    if !lanes.is_empty() {
        let (out, input) = lanes.into_iter().unzip();
        *state.data_streams.get_mut().unwrap() = Some(DataStreams { out, input, limit, ..Default::default() });
    }
    let _entered = context::enter(Arc::new(state));
    let control = Arc::new(IoControl::new());
    let input = StoppableInput { inner: socket.try_clone()?, control: control.clone() };
    let mut reader = WireInput::new(input, 8 << 10, true);
    server(&mut reader, BufWriter::new(socket), &Options::default(), control, false, None)
}

/// Starts a peer: its remote shell, or the local `xs-rs --server`. In a library run it gets a
/// process group of its own (the caller's terminal's Ctrl-C is the caller's to handle), its
/// stderr goes to the run's messages, and the run's cancel stops it.
fn start_peer(command: &mut Command, probing: bool) -> io::Result<Child> {
    use std::os::unix::process::CommandExt;

    let context = context::current();
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    if context.library {
        command.process_group(0);
    }
    let stderr = if probing || context.library { Stdio::piped() } else { Stdio::inherit() };
    let mut child = command.stderr(stderr).spawn()?;
    if !probing {
        forward_peer_stderr(&mut child);
    }
    if context.library {
        context.started(child.id());
    }
    Ok(child)
}

fn forward_peer_stderr(child: &mut Child) {
    if let Some(stderr) = child.stderr.take() {
        let _ = context::spawn_named("peer-stderr", move || {
            for line in io::BufRead::split(BufReader::new(stderr), b'\n') {
                let Ok(line) = line else { break };
                progress::stderr_line(&String::from_utf8_lossy(&line));
            }
        });
    }
}

type StartedPeer = (Child, Option<UnixDatagram>);

enum PeerTransport {
    Local,
    Ssh,
    Iroh,
    Xsh,
    ConnectedXsh(StartedPeer),
}

fn start_xsh(cli: &cli::Cli, host: &[u8], automatic: bool) -> io::Result<StartedPeer> {
    let mut command = xsh_command(host, cli, automatic);
    command.env_remove("XS_HELPER_SEND_FDS").env_remove("XS_HELPER_RECV_FDS");
    DataStreams::hand_to(&mut command)?;
    let (reader, _writer) = transport::helper_report_socket(&mut command)?;
    let child = start_peer(&mut command, automatic);
    DataStreams::close_peer_ends();
    match child {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(io::Error::new(
            error.kind(),
            "xsh transfers need xsh beside xs-rs or on PATH, or named in XS_XSH_BIN",
        )),
        result => result.map(|child| (child, Some(reader))),
    }
}

fn try_xsh(cli: &cli::Cli, host: &[u8]) -> io::Result<Option<StartedPeer>> {
    let (mut child, report) = match start_xsh(cli, host, true) {
        Ok(peer) => peer,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let stdout = child.stdout.as_mut().unwrap();
    // The probe reads only the local connector's readiness byte. Until that
    // arrives the child has not received any paths or xs transfer requests.
    let mut signal = [0];
    let ready = ffi::readable_within(stdout.as_raw_fd(), 300).and_then(|readable| {
        if readable {
            stdout.read(&mut signal).map(|count| count == 1 && signal == [0])
        } else {
            Ok(false)
        }
    });
    if matches!(ready, Ok(true)) {
        forward_peer_stderr(&mut child);
        return Ok(Some((child, report)));
    }
    let _ = child.kill();
    child.wait()?;
    context::with(|context| context.reaped(child.id()));
    ready.map(|_| None)
}

fn spawn_peer(cli: &cli::Cli, host: &[u8], selected: PeerTransport) -> io::Result<StartedPeer> {
    let iroh = match selected {
        PeerTransport::Local => {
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
            command.args(&cli.remote_options);
            return start_peer(&mut command, false).map(|child| (child, None));
        }
        PeerTransport::Xsh => return start_xsh(cli, host, false),
        PeerTransport::ConnectedXsh(peer) => return Ok(peer),
        PeerTransport::Iroh => true,
        PeerTransport::Ssh => false,
    };
    let (mut command, watch) = if iroh { (helper_command(host), None) } else { remote::transfer_command(cli, host)? };
    let program = std::path::Path::new(command.get_program()).file_name();
    let helper = iroh || program == Some(OsStr::new("xs-helper"));
    if !iroh && program == Some(OsStr::new("ssh")) {
        transport::select_ssh();
    }
    if iroh && transport::require_pq(cli, host) {
        transport::require_pq_of_helper(&mut command)?;
    }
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
    // The remote shell reads these as words of its command line, as rsync's does.
    for option in &cli.remote_options {
        command.arg(OsString::from_vec(remote::shell_quote(option.as_bytes())));
    }
    DataStreams::hand_to(&mut command)?;
    let report = if helper { transport::helper_report_socket(&mut command).ok() } else { None };
    let child = start_peer(&mut command, false);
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
        child => child.map(|child| (child, report.map(|(reader, _writer)| reader))),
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
        Some(program) => {
            // Asked for by name: its absence is an error.
            eprintln!("xs-rs: the remote program {} was not found on {host}", program.to_string_lossy());
            return remote::NOT_FOUND;
        }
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
    let text = progress::summary(&cli.options.info, false, cli.quiet);
    progress::ui_write(false, text.as_bytes());
    logfile::totals(&progress::summary(&cli.log_info(), false, false));
}

/// rsync's first line, which depends on how it would go through the list: a run that must
/// know the whole of it first says so, and one without directories says nothing.
pub(crate) fn announce_list(cli: &cli::Cli, push: bool) {
    use rsync_options::Topic;
    let options = &cli.options;
    if !options.info.shows(Topic::Flist, 1) {
        return;
    }
    let whole_first = options.delete_before
        || options.delete_after
        || options.delay_updates
        || options.prune_empty
        || cli.named.iter().any(|name| name == "no-i-r" || name == "qsort");
    let line: &[u8] = match (options.recursive && !whole_first, push) {
        (true, true) => b"sending incremental file list\n",
        (true, false) => b"receiving incremental file list\n",
        (false, _) if !options.recursive && !options.dir_requested => return,
        (false, true) => b"building file list ... done\n",
        (false, false) => b"receiving file list ... done\n",
    };
    progress::ui_write(false, line);
}

/// One server this client talks to, once it has answered the HELLO.
struct Peer {
    child: Child,
    control: Arc<IoControl>,
    watchdog: Watchdog,
    input: ActivityReader<WireInput<StoppableInput<progress::Counted<std::process::ChildStdout>>>>,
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
    selected: PeerTransport,
    role: u8,
    paths: &[OsString],
    advertised: u64,
    files_content: &[u8],
) -> io::Result<Result<Peer, i32>> {
    let xsh = matches!(selected, PeerTransport::Xsh | PeerTransport::ConnectedXsh(_));
    let ssh = matches!(selected, PeerTransport::Ssh);
    let push = role == b'R';
    let hello = client_hello(cli, role, paths, advertised);
    let list_only = cli.options.list_only;
    transport::begin_peer();
    let (mut child, transport_report) = match spawn_peer(cli, host, selected) {
        Ok(child) => child,
        // rsync's "error in IPC code".
        Err(error) if ssh && matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) => {
            let shell = remote::shell_words(cli).into_iter().next().unwrap_or_default();
            eprintln!("xs-rs: Failed to exec {}: {}", shell.to_string_lossy(), errors::describe(&error));
            return Ok(Err(14));
        }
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
    let direct_setup = advertised & (feature::DIRECT_TCP | feature::DIRECT_RELAY) != 0;
    let mut input = ActivityReader::new(WireInput::new(stdout, 256 << 10, direct_setup), control.clone());
    let mut output = BufWriter::new(progress::Counted(child.stdin.take().unwrap()));
    if let Err(error) = xs_wire::write_frame(&mut output, frame_type::HELLO, &hello).and_then(|()| output.flush()) {
        let status = child.wait()?;
        if ssh && status.code() == Some(remote::NOT_FOUND) {
            return Ok(Err(remote_missing(cli, host, files_content)));
        }
        if xsh && status.code() == Some(30) {
            return Ok(Err(peer_timeout()));
        }
        return Err(error);
    }
    control.note_write(true);

    let reply: Frame = loop {
        let received = match protocol::read_checked(&mut input, false, 0) {
            Err(error) if xsh && error.kind() == io::ErrorKind::UnexpectedEof => {
                drop(output);
                return if child.wait()?.code() == Some(30) { Ok(Err(peer_timeout())) } else { Err(error) };
            }
            received => received?,
        };
        let Some(frame) = received else {
            let status = child.wait()?;
            // Nothing answered: a remote shell's 127 means there was no program to run.
            if ssh && status.code() == Some(remote::NOT_FOUND) {
                return Ok(Err(remote_missing(cli, host, files_content)));
            }
            if xsh && status.code() == Some(30) {
                return Ok(Err(peer_timeout()));
            }
            if ssh && transport::require_pq(cli, host) {
                transport::finish();
                if let Some(reason) = transport::refusal(&String::from_utf8_lossy(host)) {
                    eprintln!("xs-rs: {reason}");
                    return Ok(Err(4));
                }
            }
            // A wrapper that turned out to run rsync, which has answered nothing to a HELLO.
            if ssh && cli.rsync_path.is_some() && cli.remote_options.is_empty() && matches!(status.code(), Some(1..=35)) {
                let reason =
                    format!("{} did not answer as xs-rs", cli.rsync_path.as_deref().unwrap_or_default().to_string_lossy());
                let stdin = (cli.files_from.as_deref() == Some(OsStr::new("-"))).then_some(files_content);
                return Ok(Err(fallback::run_rsync(cli, &reason, 12, stdin)));
            }
            // -M options can stop a local copy's peer as they can a remote one.
            if ssh || !cli.remote_options.is_empty() {
                // As rsync: a stream error, or the shell's own status when that is higher
                // (ssh's 255).
                let side = if push { "sender" } else { "Receiver" };
                eprintln!("xs-rs: connection unexpectedly closed (0 bytes received so far) [{side}]");
                return Ok(Err(status.code().map_or(12, |code| code.max(12))));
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
    if let Some(report) = transport_report {
        transport::read_endpoint_report(report, if xsh { TransportKind::Xsh } else { TransportKind::Iroh });
    }
    if ssh && ciphers::is_ssh(&remote::shell_words(cli)) {
        // A relay can omit the AES capability when its other data endpoint lacks it.
        // Only learn about this SSH peer's hardware when it was asked to report it.
        if advertised & feature::AES_HARDWARE != 0 {
            ciphers::remember(host, features & feature::AES_HARDWARE != 0);
        }
        let name = String::from_utf8_lossy(host);
        if transport::require_pq(cli, host) {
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
    if let Some(sink) = context::with(|context| context.connection_sink.clone()) {
        if let Some(transport) = transport::info() {
            sink(&transport);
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
        return Ok(Err(fallback::run_rsync_past_xs(cli, "peer does not support source listing", 4, stdin)));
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
    if cli.options.prune_empty && features & feature::PRUNE_EMPTY == 0 {
        eprintln!("xs-rs: peer does not support --prune-empty-dirs");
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
fn configure_peer(peer: &mut Peer, cli: &mut cli::Cli, role: u8, files_content: &[u8]) -> io::Result<Result<(), i32>> {
    let push = role == b'R';
    let Peer { child, control, input, output, features, .. } = peer;
    let features = *features;
    if features & feature::DELTA_SEED != 0 {
        let seed = std::num::NonZeroU64::new(cli.options.delta_seed)
            .ok_or_else(|| io::Error::other("missing negotiated delta checksum seed"))?;
        let config = Config::DeltaSeed(seed).encode();
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        control.note_write(true);
    }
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
    if features & feature::LINK_DEST != 0 {
        // As the C++ sends it: the directories when pushing, none when pulling.
        let dirs =
            if push { cli.options.alt_dirs.iter().map(|dir| dir.as_os_str().as_bytes().to_vec()).collect() } else { Vec::new() };
        let config = Config::LinkDest { dirs }.encode();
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
        // Mode 1: the list follows. Mode 2: the server reads it at the path and sends it back.
        let remote_list = cli.files_from_remote.as_ref().map(|(_, path)| path.clone());
        let config = match &remote_list {
            Some(path) => Config::Files { mode: 2, from0: cli.options.from0, path: path.clone() },
            None => Config::Files { mode: 1, from0: cli.options.from0, path: Vec::new() },
        }
        .encode();
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        let mut written = 0;
        while remote_list.is_none() && written < files_content.len() {
            let end = (written + 65536).min(files_content.len());
            let frame = xs_wire::config::files_data(&files_content[written..end]).map_err(protocol::decode_err)?;
            xs_wire::write_frame(output, frame.kind, &frame.payload)?;
            written = end;
        }
        if remote_list.is_none() {
            let end = xs_wire::config::files_end(files_content.len() as u64);
            xs_wire::write_frame(output, end.kind, &end.payload)?;
            output.flush()?;
        }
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
        if remote_list.is_some() {
            let mut content = Vec::new();
            loop {
                let Some(frame) = protocol::read_checked(input, true, features)? else {
                    return Ok(Err(12));
                };
                match frame.kind {
                    frame_type::FILES_DATA if !frame.payload.is_empty() && frame.payload.len() <= 65536 => {
                        content.extend_from_slice(&frame.payload)
                    }
                    frame_type::FILES_END => {
                        let expected = xs_wire::config::decode_files_end(&frame.payload).map_err(protocol::decode_err)?;
                        if expected != content.len() as u64 {
                            return protocol::bad("protocol error: incomplete files-from stream");
                        }
                        break;
                    }
                    // The server could not read the list.
                    frame_type::MSG => {
                        let message = xs_wire::Message::decode(&frame.payload).map_err(protocol::decode_err)?;
                        if !message.text.is_empty() {
                            eprintln!("xs-rs: {}", message.text);
                        }
                        let _ = child.kill();
                        let _ = child.wait();
                        return Ok(Err(message.code as i32));
                    }
                    _ => return protocol::bad("protocol error: malformed files-from data"),
                }
            }
            // A push sends what the list names.
            if let (Some(own), Some(far)) = (&cli.options.iconv, cli.options.peer_iconv.as_ref().filter(|far| *far != b".")) {
                content = charset::between(far, own, &content);
            }
            let mut record = Vec::new();
            let mut names = Vec::new();
            crate::config::parse_names(&content, frame.payload[0] == 1, &mut names, &mut record);
            cli.options.file_names = names;
        }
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
    if features & feature::PRUNE_EMPTY != 0 {
        let config = Config::Prune.encode();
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
    if features & feature::OPTIONS != 0 {
        let config = Config::Options(extra_options::for_peer(&cli.options, role)).encode();
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        control.note_write(true);
    }
    Ok(Ok(()))
}

/// `direct` in a host's `[host.xs]` table (hosts.toml): whether its copies use `--direct` unasked.
fn host_direct(host: &x_hosts::Host) -> io::Result<bool> {
    let invalid = |text: String| io::Error::other(format!("hosts.toml: host {:?}: {text}", host.name));
    let mut direct = false;
    for (key, value) in host.tool("xs").into_iter().flatten() {
        match (key.as_str(), value.as_bool()) {
            ("direct", Some(on)) => direct = on,
            ("direct", None) => return Err(invalid("xs.direct must be true or false".into())),
            _ => return Err(invalid(format!("xs.{key}: unknown key (only direct is read)"))),
        }
    }
    if direct && host.transport == HostTransport::Xsh {
        return Err(invalid("xs.direct needs ssh, and transport is \"xsh\": leave one of them out".into()));
    }
    Ok(direct)
}

/// How to reach the host, and `--direct` where hosts.toml asks for it.
fn host_transport(cli: &mut cli::Cli, specs: &[cli::RemoteSpec], remote: &[usize]) -> io::Result<HostTransport> {
    // A specified shell or remote program keeps its existing behavior. An SSH user,
    // IP literal with colons, or rsync daemon address is not an xsh peer alias.
    if cli.rsh.is_some() || cli.rsync_path.is_some()
        || std::env::var_os("XSYNC_RSH").is_some() || std::env::var_os("RSYNC_RSH").is_some()
    {
        return Ok(HostTransport::Ssh);
    }
    let host = specs[remote[0]].host.as_slice();
    if host.is_empty() || host.starts_with(b"-")
        || !host.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        || remote.iter().any(|&i| {
            specs[i].host != host || !cli.paths[i].as_bytes().strip_prefix(host)
                .and_then(|suffix| suffix.strip_prefix(b":"))
                .is_some_and(|path| !path.starts_with(b":"))
        })
    {
        return Ok(HostTransport::Ssh);
    }
    let hosts = x_hosts::Hosts::load().map_err(io::Error::other)?;
    let name = std::str::from_utf8(host).expect("host alias is ASCII");
    let host = hosts.as_ref().and_then(|hosts| hosts.get(name));
    let transport = host.map_or(HostTransport::Auto, |host| host.transport);
    let by_default = host.map_or(Ok(false), host_direct)?;
    if transport == HostTransport::Xsh || cli.xsh_lanes.is_some() || cli.options.list_only {
        return Ok(transport);
    }
    cli.options.direct = cli.direct.unwrap_or(by_default);
    // An xsh daemon that answers would otherwise be used, where --direct means nothing.
    Ok(if cli.options.direct { HostTransport::Ssh } else { transport })
}

fn peer_timeout() -> i32 {
    progress::eprint_code(30, "xs-rs: remote peer timed out in data send/receive");
    30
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
    // What only rsync does (batch files, --copy-as) goes to it whole, before anything is read.
    if let Some(reason) = cli.left_to_rsync.filter(|_| !cli.options.list_only || cli.read_batch) {
        return Ok(fallback::run_rsync(cli, reason, 4, None));
    }
    if cli.old_args && cli.paths.iter().any(|path| cli::parse_remote(path).remote) {
        return Ok(fallback::run_rsync(cli, "--old-args is left to rsync: its remote shell splits the paths", 4, None));
    }
    if let Some(when) = cli.stop_at {
        signals::stop_at(when);
    }
    if let Some((own, far)) = &cli.iconv {
        let own = charset::resolve(own);
        if let Err(text) = charset::check(&own) {
            eprintln!("xs-rs: {text}");
            return Ok(4);
        }
        cli.options.iconv = Some(own);
        cli.options.peer_iconv = Some(far.clone());
    }
    let remotes = cli.paths.iter().map(|path| cli::parse_remote(path).remote);
    cli.options.local_run = !remotes.clone().any(|remote| remote);
    // Between two remote hosts (`relay`) one may know of it and the other not.
    cli.options.soft_errors = cli.options.del && !remotes.clone().all(|remote| remote);
    let list_only = cli.options.list_only;
    // As rsync: munged links are only harmless while their prefix leads nowhere.
    if cli.options.munge_links && std::path::Path::new("/rsyncd-munged").is_dir() {
        progress::stderr_line("xs-rs: Symlink munging is unsafe when a /rsyncd-munged/ directory exists.");
        return Ok(4);
    }
    if cli.paths.len() < 2 && !(list_only && !cli.paths.is_empty()) {
        crate::progress::stderr_line("xs-rs: usage: xs-rs [options] SRC... DEST");
        return Ok(1);
    }
    // Progress is on for a terminal unless asked otherwise; -q turns it off, as in C++ xs.
    let progress_on = !list_only && cli.verbose >= 0 && progress::wanted(cli.progress);
    cli.options.progress = progress_on;
    output::set_human(if cli.human_ungrouped { output::PLAIN } else { cli.human });
    output::set_quiet(cli.verbose < 0);
    context::with(|context| context.all_to_stderr.store(cli.all_to_stderr, std::sync::atomic::Ordering::Relaxed));
    // As rsync: a log that cannot be opened is reported, then ignored.
    if let Some(path) = cli.log_file.clone() {
        if !logfile::open(&path) {
            cli.options.log_format = None;
            cli.options.configure_output();
        }
    }
    progress::begin();
    // HOST:PATH, or :PATH for the transfer's remote host: the server reads the list.
    if let Some(value) = cli.files_from.as_deref().filter(|_| cli.files_from_content.is_none()) {
        let bytes = value.as_bytes();
        if let Some(colon) = bytes.iter().position(|&b| b == b':' || b == b'/').filter(|&i| bytes[i] == b':') {
            cli.files_from_remote = Some((bytes[..colon].to_vec(), bytes[colon + 1..].to_vec()));
            cli.files_from = None;
        }
    }
    let files_content = match load_files_from(cli) {
        Ok(content) => content,
        Err(error) => {
            let path = cli.files_from.as_deref().unwrap_or_default().to_string_lossy();
            eprintln!("xs-rs: failed to open files-from file {path}: {}", errors::describe(&error));
            return Ok(1);
        }
    };
    if cli.options.files_from_set {
        let mut record = Vec::new();
        let mut names = Vec::new();
        crate::config::parse_names(&files_content, cli.options.from0, &mut names, &mut record);
        cli.options.file_names = names;
    }
    let specs: Vec<cli::RemoteSpec> = cli.paths.iter().map(|path| cli::parse_remote(path)).collect();
    let remote_indices: Vec<usize> = specs.iter().enumerate().filter(|(_, spec)| spec.remote).map(|(i, _)| i).collect();
    let local = remote_indices.is_empty();
    // An rsync daemon (host::module, rsync://): rsync speaks its protocol.
    if remote_indices.iter().any(|&i| cli::daemon_address(&cli.paths[i])) {
        let stdin = (cli.files_from.as_deref() == Some(OsStr::new("-"))).then_some(&files_content[..]);
        return Ok(fallback::run_rsync(cli, "rsync daemon addresses are left to rsync", 4, stdin));
    }
    // --rsync-path naming rsync: the far side will speak its protocol.
    if !local {
        if let Some(command) = cli.rsync_path.as_deref().filter(|command| fallback::names_rsync(command)) {
            let reason = format!("--rsync-path={} runs rsync", command.to_string_lossy());
            let stdin = (cli.files_from.as_deref() == Some(OsStr::new("-"))).then_some(&files_content[..]);
            return Ok(fallback::run_rsync(cli, &reason, 4, stdin));
        }
    }
    if let Some(name) = &cli.daemon_only {
        let verb = if name == "contimeout" { "connecting to" } else { "accessing" };
        eprintln!("xs-rs: The --{name} option may only be used when {verb} an rsync daemon.");
        return Ok(1);
    }
    if let Some((host, _)) = &cli.files_from_remote {
        if local {
            eprintln!("xs-rs: --files-from cannot be remote when the transfer is local");
            return Ok(1);
        }
        if !host.is_empty() && remote_indices.iter().any(|&i| &specs[i].host != host) {
            eprintln!("xs-rs: --files-from hostname is not the same as the transfer hostname");
            return Ok(1);
        }
    }
    let xsh = remote_indices.iter().any(|&i| specs[i].xsh);
    if xsh {
        let host = &specs[remote_indices[0]].host;
        if host.is_empty() || remote_indices.iter().any(|&i| !specs[i].xsh || &specs[i].host != host) {
            eprintln!("xs-rs: xsh: addresses need one paired peer (xsh:PEER/PATH)");
            return Ok(1);
        }
        if cli.rsh.is_some() || cli.rsync_path.is_some() {
            eprintln!("xs-rs: xsh: addresses use the xsh service; leave out -e and --rsync-path");
            return Ok(1);
        }
        if !list_only && remote_indices.len() > 1 && specs.last().is_some_and(|spec| spec.remote) {
            eprintln!("xs-rs: xsh: transfers need a local source or destination");
            return Ok(1);
        }
        cli.fallback = Some(false);
    }
    if !local && !xsh {
        transport::load_pq_defaults(cli)?;
    }
    if remote_indices.iter().any(|&i| transport::require_pq(cli, &specs[i].host)) {
        // rsync would open an SSH connection of its own without the requirement.
        cli.fallback = Some(false);
    }
    if list_only {
        // Every path is a source: listed here, or all of them listed by one remote server.
        if local {
            logfile::line("building file list");
            announce_list(cli, true);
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
        if transport::require_pq(cli, &[]) {
            eprintln!("xs-rs: --require-pq is supported for SSH and iroh transfers; the S3 transport cannot enforce it");
            return Ok(4);
        }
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
    if !local && !between_hosts && !specs.last().is_some_and(|spec| spec.remote) {
        // As rsync: a pull has one far side, and every source is on it.
        let sources = &specs[..specs.len() - 1];
        if let Some(at) = sources.iter().position(|spec| !spec.remote) {
            eprintln!("Unexpected local arg: {}", cli.paths[at].to_string_lossy());
            eprintln!("If arg is a remote file/dir, prefix it with a colon (:).");
            return Ok(1);
        }
        if sources.iter().any(|spec| !spec.host.is_empty() && spec.host != sources[0].host) {
            eprintln!("All source args must come from the same machine.");
            return Ok(1);
        }
    }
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
        if cli.xsh_lanes.is_some() {
            eprintln!("xs-rs: --lanes needs one local endpoint and one xsh peer");
            return Ok(1);
        }
        if cli.options.journal || cli.watch_batch.is_some() {
            eprintln!("xs-rs: --journal and --watch run on the source's host: run them there, as a push");
            return Ok(1);
        }
        if cli.options.dest_index && (cli.options.atimes > 0 || cli.options.crtimes) {
            eprintln!("xs-rs: --dest-index does not work with -U (--atimes) or -N (--crtimes)");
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
    // One source, named without a trailing slash: where its folder lands (UX-U1).
    let source_path: Option<Vec<u8>> = match (cli.paths.len(), local || push) {
        (2, true) => Some(local_sources[0].as_bytes().to_vec()),
        (2, false) => remote_paths.first().cloned(),
        _ => None,
    };
    let own_terminal = progress_on && !cli::as_rsync() && io::stderr().is_terminal();
    if own_terminal && !list_only && (local || !push) {
        if let Some(warning) = source_path.as_deref().and_then(|source| nested_copy_warning(source, local || push, &local_dest)) {
            progress::stderr_line(&warning);
        }
    }
    if cli.options.dest_index && (cli.options.atimes > 0 || cli.options.crtimes) && !list_only {
        // Access times change whenever a file is read: an index cannot keep them.
        eprintln!("xs-rs: --dest-index does not work with -U (--atimes) or -N (--crtimes)");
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
    let policy = if xsh {
        HostTransport::Xsh
    } else if local || object_store || iroh {
        HostTransport::Ssh
    } else {
        host_transport(cli, &specs, &remote_indices)?
    };
    if cli.xsh_lanes.is_some() && policy == HostTransport::Ssh {
        eprintln!("xs-rs: --lanes needs an xsh peer");
        return Ok(1);
    }
    let selected = if local || object_store {
        PeerTransport::Local
    } else if iroh {
        PeerTransport::Iroh
    } else {
        match policy {
            HostTransport::Xsh => PeerTransport::Xsh,
            HostTransport::Ssh => PeerTransport::Ssh,
            HostTransport::Auto => {
                DataStreams::for_xsh(cli, list_only)?;
                match try_xsh(cli, &host)? {
                    Some(peer) => PeerTransport::ConnectedXsh(peer),
                    None => {
                        DataStreams::take();
                        PeerTransport::Ssh
                    }
                }
            }
        }
    };
    let xsh = matches!(selected, PeerTransport::Xsh | PeerTransport::ConnectedXsh(_));
    if cli.options.direct && (local || iroh || xsh || list_only) {
        if !list_only && cli.verbose >= 0 {
            let reason = match (local, xsh) {
                (true, _) => "a local copy",
                (_, true) => "an xsh transfer",
                _ => "an iroh: address, which has its own connections",
            };
            eprintln!("xs-rs: --direct is for a remote host over ssh; ignored for {reason}");
        }
        cli.options.direct = false;
    }
    if matches!(selected, PeerTransport::Xsh) {
        DataStreams::for_xsh(cli, list_only)?;
    } else if !matches!(selected, PeerTransport::Local | PeerTransport::Xsh | PeerTransport::ConnectedXsh(_)) {
        DataStreams::for_client()?;
    }
    // Paths and the list go to the far side whole, in its charset (`.` is one it must name).
    let far_charset = cli.options.peer_iconv.clone().filter(|charset| charset != b"." && !local);
    let to_far = |text: &[u8]| match (&cli.options.iconv, &far_charset) {
        (Some(own), Some(far)) => charset::between(own, far, text),
        _ => text.to_vec(),
    };
    let hello_paths: Vec<OsString> = remote_paths.iter().map(|p| OsString::from_vec(to_far(p))).collect();
    let files_content = if push { files_content } else { to_far(&files_content) };

    let advertised = client_advertised(&cli.options, cli.verbose, role);
    let mut peer = match open_peer(cli, &host, selected, role, &hello_paths, advertised, &files_content)? {
        Ok(peer) => peer,
        Err(code) => return Ok(code),
    };
    cli.options.delta_seed = delta::session_seed(peer.features).inspect_err(|_| peer.stop())?;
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
    input.get_mut().finish_setup();
    if list_only {
        announce_list(cli, false);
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
        if xsh && status.code() == Some(30) {
            return Ok(peer_timeout());
        }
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

    if !push && cli.options.cvs_exclude {
        cli.options.filters.keep_cvs_ignored();
    }
    announce_list(cli, push);
    let mut events = output::Output::new(&cli.options, cli.verbose);
    events.log_verbose(cli.verbose_given);
    if cli.options.info.shows(rsync_options::Topic::DebugDeltasum, 1) {
        // rsync sends whole files in a local copy unless told otherwise; xs compares there
        // too, and says what rsync says of the same command line.
        let whole = cli.options.whole_file || (local && !cli.named.iter().any(|name| name == "no-whole-file" || name == "no-W"));
        let text = if whole { "disabled for local transfer or --whole-file" } else { "enabled" };
        events.push(output::message(output::Phase::Compared, b"", true, format!("delta-transmission {text}").into_bytes()));
    }
    progress::stats().typed.store(features & feature::OUTPUT != 0, std::sync::atomic::Ordering::Relaxed);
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
    let mut result = if push {
        drop(data_in);
        run_sender(&mut input, output, &cli.options, features, &local_sources, control, Some(&mut events), data_out)
    } else {
        drop(data_out);
        run_receiver(&mut input, output, &cli.options, features, &local_dest, control, Some(&mut events), data_in)
    };
    if !push && cli.options.info.shows(rsync_options::Topic::Remove, 1) && matches!(result, Ok(0 | 23..=25)) {
        // What the sender removed last it says after this side has all it needs.
        while let Ok(Some(frame)) = protocol::read_checked(&mut input, true, features) {
            if frame.kind == frame_type::MSG {
                let _ = transfer::msg_code(&frame);
            }
        }
    }
    for (path, text) in output::take_notes() {
        events.push(output::message(output::Phase::End, &path, false, text));
    }
    events.flush();
    drop(input);
    // DONE settles a successful transfer without another round trip. On failure,
    // the connector's timeout status is more specific than a broken engine pipe.
    if !matches!(result, Ok(0)) {
        let status = child.wait()?;
        if status.code() == Some(30) && (matches!(result, Ok(12)) || xsh && matches!(result, Ok(2) | Err(_))) {
            result = Ok(peer_timeout());
        }
    }
    // --remove-source-files: a source that could not be removed is the sender's last word.
    if !push && cli.options.remove_source && matches!(result, Ok(0)) && child.wait()?.code() == Some(errors::PARTIAL) {
        result = Ok(errors::PARTIAL);
    }
    let finished = matches!(result, Ok(0 | 23 | 24 | 25));
    if own_terminal {
        let dest_given = cli.paths.last().unwrap().as_bytes();
        let local_dest_path = (local || !push).then(|| std::path::Path::new(OsStr::from_bytes(&local_dest)));
        if let Some(folder) = top_folder(source_path.as_deref(), local || push, cli.paths.len() > 2, dest_given, local_dest_path) {
            progress::written_into(folder);
        }
    }
    if progress_on {
        progress::stop(finished, *result.as_ref().unwrap_or(&12));
    }
    if finished {
        let text = progress::summary(&cli.options.info, cli.options.dry_run, cli.quiet);
        progress::ui_write(false, text.as_bytes());
        logfile::totals(&progress::summary(&cli.log_info(), cli.options.dry_run, false));
    }
    result
}

/// `xs-rs`: the whole program, as the `xs-rs` binary and the `xcalibur` multicall binary run it.
pub fn main() {
    buffers::limit_arenas();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    // The far side of a real rsync, or a daemon: rsync's own.
    if fallback::started_by_rsync(&args) && args.iter().any(|arg| arg == "--server" || arg == "--daemon") {
        std::process::exit(fallback::become_rsync(&args, "this command line"));
    }
    // A browse session (xxplorer's remote view) has its own protocol and nothing else to parse.
    if args.len() == 1 && args[0] == xs_browse::OPTION {
        std::process::exit(xs_browse::server::serve_stdio());
    }
    let flags = || args.iter().take_while(|arg| *arg != "--");
    let sandbox_requested = flags().any(|arg| {
        arg == "--receiver-sandbox" || arg.as_bytes().starts_with(b"--receiver-sandbox=")
    });
    let server_mode = args.iter().any(|arg| arg == "--server");
    // The sandbox receiver installs its signal thread after joining its namespace.
    // Other modes keep signal handling even while options read from a pipe.
    if !sandbox_requested {
        signals::install(server_mode);
    }
    // Reading the umask sets it for a moment: done here, no other thread can create a file
    // under the wrong mask meanwhile.
    ffi::current_umask();
    let given = args;
    let args = if download::has_url(&given) {
        given.clone()
    } else {
        defaults::with_defaults(given.clone()).unwrap_or_else(|message| {
            eprintln!("xs-rs: {message}");
            std::process::exit(1)
        })
    };
    let flags = || args.iter().take_while(|arg| *arg != "--");
    let parsed = cli::parse(args.clone());
    if sandbox_requested && parsed.as_ref().is_ok_and(|cli| cli.receiver_sandbox.is_none()) {
        signals::install(server_mode);
    }
    let http = flags().any(|arg| arg == "--download") || match &parsed {
        Ok(cli) => !cli.server && download::has_url(&cli.paths),
        Err(_) => download::has_url(&args),
    };
    if http && flags().any(|arg| arg == "--help") {
        println!("{HELP}");
        return;
    }
    if http && !flags().any(|arg| arg == "--version") {
        std::process::exit(download::run(args));
    }
    let mut cli = match parsed {
        Ok(cli) => cli,
        Err(message) => {
            let code = cli::error_code(&message);
            if server_mode {
                eprintln!("xs-rs: on remote machine: {message}");
            } else {
                eprintln!("xs-rs: {}", defaults::blame(with_suggestion(message), &given));
            }
            std::process::exit(code);
        }
    };
    if cli.help {
        println!("{HELP}");
        return;
    }
    if cli.version {
        if cli::as_rsync() {
            // Scripts read this line for what rsync can do.
            println!("rsync  version {}  protocol version {}", rsync_options::LIKE, rsync_options::LIKE_PROTOCOL);
        }
        println!("xs-rs {} (protocol {}, git {})", env!("CARGO_PKG_VERSION"), VERSION, env!("XS_RS_GIT"));
        return;
    }
    if let Some(text) = &cli.help_text {
        print!("{text}");
        return;
    }
    if cli.upgrade {
        let code = remote::upgrade(&cli).unwrap_or_else(|error| {
            eprintln!("xs-rs: {error}");
            11
        });
        std::process::exit(code);
    }
    if let Some(host) = cli.install.clone() {
        let code = transport::load_pq_defaults(&mut cli)
            .and_then(|()| remote::install(&cli, &host, cli.options.force))
            .unwrap_or_else(|error| {
                eprintln!("xs-rs: {error}");
                11
            });
        std::process::exit(code);
    }
    if !cli.server {
        if let Some(code) = disk_image::run(&cli) {
            std::process::exit(code);
        }
    }
    if cli.server {
        if let Some(name) = unheard_server_option(&cli) {
            eprintln!("xs-rs: on remote machine: --{name}: not an option xs takes for the far side alone");
            std::process::exit(1);
        }
        if let Some((own, _)) = &cli.iconv {
            cli.options.iconv = Some(charset::resolve(own));
        }
        if let Some(path) = cli.log_file.clone() {
            logfile::open(&path);
            cli.options.log_format = Some(cli.log_file_format.clone().unwrap_or_else(|| b"%i %n%L".to_vec()));
        }
    }
    let result = if cli.server {
        let setup = if cli.receiver_sandbox.is_some() {
            receiver_sandbox::close_inherited()
        } else {
            DataStreams::inherited();
            Ok(())
        };
        match setup.and_then(|()| protocol_stdio()) {
            Ok((input, output)) => {
                let control = Arc::new(IoControl::new());
                let input = StoppableInput { inner: input, control: control.clone() };
                let mut reader = WireInput::new(input, 256 << 10, true);
                server(&mut reader, BufWriter::new(output), &cli.options, control, true, cli.receiver_sandbox.as_deref())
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
            let code = match error.kind() {
                io::ErrorKind::InvalidData => 2,
                // An argument that cannot be meant (`-R` with `..` in a path).
                io::ErrorKind::InvalidInput => 1,
                _ => 12,
            };
            std::process::exit(code);
        }
    }
}

/// The last part of a source as given, unless it ends in `/` or is `.` or `..`: then its
/// contents are copied, not the folder.
fn named_component(path: &[u8]) -> Option<&[u8]> {
    if path.ends_with(b"/") {
        return None;
    }
    let name = path.rsplit(|&byte| byte == b'/').next()?;
    (!name.is_empty() && name != b"." && name != b"..").then_some(name)
}

/// The trailing-slash trap (UX-U1): `xs photos backup/photos` makes `backup/photos/photos`.
/// Said only while that folder does not exist yet; a local source must be a folder.
fn nested_copy_warning(source: &[u8], source_local: bool, dest: &[u8]) -> Option<String> {
    let name = named_component(source)?;
    let dest_trimmed = dest.strip_suffix(b"/").unwrap_or(dest);
    let dest_name = dest_trimmed.rsplit(|&byte| byte == b'/').next()?;
    if dest_name != name || (source_local && !std::path::Path::new(OsStr::from_bytes(source)).is_dir()) {
        return None;
    }
    let nested = std::path::Path::new(OsStr::from_bytes(dest_trimmed)).join(OsStr::from_bytes(name));
    if nested.symlink_metadata().is_ok() {
        return None;
    }
    let source = String::from_utf8_lossy(source);
    Some(format!(
        "xs-rs: this copies {source} into {}/, a folder inside one of the same name; to copy what is in {source}, write {source}/",
        nested.display()
    ))
}

/// The folder a transfer wrote into, as the user named it, for the closing line (UX-U1): the
/// source's own folder inside the destination, or the destination when the contents went
/// there. None for one file copied to a file.
fn top_folder(source: Option<&[u8]>, source_local: bool, many: bool, dest: &[u8], local_dest: Option<&std::path::Path>) -> Option<String> {
    let dest_text = String::from_utf8_lossy(dest);
    let base = dest_text.trim_end_matches('/');
    let join = |name: &str| match base {
        "" if dest.starts_with(b"/") => format!("/{name}"),
        "" => name.to_string(),
        _ if base.ends_with(':') => format!("{base}{name}"),
        _ => format!("{base}/{name}"),
    };
    let dest_is_dir = match local_dest {
        Some(path) => path.is_dir(),
        None => many || dest.ends_with(b"/") || source.is_some_and(|source| source_local && std::path::Path::new(OsStr::from_bytes(source)).is_dir()),
    };
    if !many {
        if let Some(name) = source.and_then(named_component) {
            let name = String::from_utf8_lossy(name);
            let folder = match local_dest {
                Some(path) => path.join(&*name).is_dir(),
                None => source_local && std::path::Path::new(OsStr::from_bytes(source.unwrap())).is_dir(),
            };
            if folder {
                return Some(format!("{}/", join(&name)));
            }
        }
    }
    dest_is_dir.then(|| if base.is_empty() || base.ends_with(':') { dest_text.to_string() } else { format!("{base}/") })
}

/// An unknown `--name` names the option probably meant, under xs's own name (UX-U44).
fn with_suggestion(message: String) -> String {
    let unknown = message.strip_prefix("--").and_then(|rest| rest.strip_suffix(": unknown option"));
    match unknown.filter(|_| !cli::as_rsync()).and_then(|name| cli::did_you_mean(name, HELP)) {
        Some(option) => format!("{message} (did you mean {option}?)"),
        None => message,
    }
}

/// `xs-rs --help`. Each option here is in [`OPTIONS`], which the man page is made from.
const HELP: &str = "xs-rs: a Rust xs speaking the version 4 stream

usage: xs-rs [options] SRC... DEST
       xs-rs [download options] HTTP_URL... [DEST]
       xs-rs --download --input-file=LIST [DEST]
       xs-rs --write-devices IMAGE /dev/DISK
       xs-rs /dev/DISK BACKUP.img.zst
       xs-rs --server
       xs-rs --browse

  -a, --archive             archive mode
  -n, --dry-run             show what would change and write nothing
      --safe-links          skip symlinks whose targets leave the transfer root
      --inplace             update existing regular files in place, preserving hardlinks
      --append[-verify]     send only what a shorter destination file lacks (and check
                            what it has first)
      --partial-dir=DIR     keep an interrupted file in DIR and resume from it
      --delay-updates       put every updated file in place at the end
  -T, --temp-dir=DIR        write temporary files in DIR
      --link-dest=DIR       hard-link files that match those in DIR (an earlier
                            snapshot); --compare-dest leaves them out, --copy-dest
                            copies them from there
  -b, --backup              keep replaced and deleted files as NAME~ (--suffix), or
                            in --backup-dir=DIR
      --remove-source-files remove each source file once the destination has it
                            (sent, or already up to date); directories stay
  -j, --jobs=N              worker threads or connections per download (default 4)
  -z, --compress            zstd frames
      --no-auto-compress    pushing without -z, never compress (by default a pushing
                            client compresses while the link is slower than compression)
      --direct              over ssh, send file data on sealed TCP connections of its
                            own; hosts.toml can ask for it (direct = true under
                            [host.xs]), and --no-direct turns it off
  -e COMMAND                remote shell (or $XSYNC_RSH, $RSYNC_RSH)
      --rsync-path=P        remote program (default: xs-rs, ~/.local/bin/xs-rs,
                            $XSYNC_REMOTE_PATH, then the C++ xs)
      --progress[=WHEN]     the live display; =json writes the suite's NDJSON events
                            to stderr (docs/events.md); =never turns it off
      --install HOST        install or upgrade HOST:~/.local/bin/xs-rs
      --upgrade             install the latest signed release over this executable
      --force               with --install or --upgrade, permit a downgrade
      --insecure-mirror     with --install or --upgrade, allow a signed HTTP or file mirror
      --receiver-sandbox=ROOT
                            confine a Linux filesystem --server receiver to ROOT
      --no-fallback         fail, rather than run rsync, when the remote has no xs-rs
      --require-pq          refuse a connection without a post-quantum key exchange
                            (or $XSYNC_REQUIRE_PQ=1)
      --lanes=N             fix the xsh data lane count (0 to use QUIC control only, default adaptive)
      --server              speak the server side on stdin/stdout
      --browse              serve a read-only browse session on stdin/stdout (file managers)

rsync's other options work as rsync 3.5's do. rsync itself runs for its daemon
(host::module, rsync://, --daemon), batch files, --copy-as, --old-args and a remote
without xs-rs. Options for every run go in ~/.config/xsync/config (or $XSYNC_CONFIG),
one or more to a line, and in $XSYNC_OPTS; the command line has the last word.

HTTP(S) downloads:
  -s, --split=N             connections per download (also -jN)
  -x, --max-connection-per-server=N   cap a download's connections to its server
      --max-concurrent-downloads=N   simultaneous files (default 4)
  -k, --min-split-size=SIZE  minimum range size in bytes (optional K, M or G)
  -c, --continue[=BOOL]     resume using verified partial data (default true)
  -d, --dir=DIR             download into DIR
  -o, --out=NAME            filename for a single download
  -i, --input-file=LIST      one HTTP(S) URL per line; - reads stdin
      --download            select HTTP(S) mode explicitly for an input list
      --checksum=TYPE:HEX   verify SHA-256, SHA-512 or BLAKE3 before publishing
      --allow-overwrite    replace an existing regular file after verification
      --max-tries=N        attempts per request (default 3)
      --retry-wait=SEC     delay between attempts (default 1 second)
      --timeout=SEC        HTTP read/write timeout (default 30 seconds)
      --connect-timeout=SEC    HTTP connection timeout (default 15 seconds)
      --header='K: V'      add an HTTP request header (repeatable)
      --user-agent=TEXT    HTTP User-Agent
      --referer=URL        HTTP Referer

Device images (Linux):
      --write-devices      stream a raw or compressed image to a block device
      --force-device       allow a mounted, busy or non-removable target
      --no-verify          skip reading the written device back";

/// The options `--help` lists, for the man page and completions (plan.md CONTRACT-2); a test
/// checks that the parser takes each one and that `--help` lists it. xs-rs takes rsync's other
/// options too (see the man page's DESCRIPTION).
#[cfg(test)]
const OPTIONS: &[x_docs::Opt] = &[
    x_docs::Opt::flag(Some('a'), "archive", "archive mode"),
    x_docs::Opt::flag(Some('n'), "dry-run", "show what would change and write nothing"),
    x_docs::Opt::flag(None, "safe-links", "skip symlinks whose targets leave the transfer root"),
    x_docs::Opt::flag(None, "inplace", "update existing regular files in place, preserving hardlinks"),
    x_docs::Opt::value(Some('j'), "jobs", "N", "worker threads or connections per download (default 4)"),
    x_docs::Opt::flag(Some('z'), "compress", "zstd frames"),
    x_docs::Opt::flag(
        None,
        "no-auto-compress",
        "pushing without -z, never compress (by default a pushing client compresses while the link is slower than compression)",
    ),
    x_docs::Opt::flag(
        None,
        "direct",
        "over ssh, send file data on sealed TCP connections of its own; hosts.toml can ask for it (direct = true under [host.xs]), and --no-direct turns it off",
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
    x_docs::Opt::value(None, "install", "HOST", "install or upgrade HOST:~/.local/bin/xs-rs"),
    x_docs::Opt::flag(None, "upgrade", "install the latest signed release over this executable"),
    x_docs::Opt::flag(None, "force", "with --install or --upgrade, permit a downgrade"),
    x_docs::Opt::flag(None, "insecure-mirror", "with --install or --upgrade, allow a signed HTTP or file mirror"),
    x_docs::Opt::value(None, "receiver-sandbox", "ROOT", "confine a Linux filesystem --server receiver to ROOT"),
    x_docs::Opt::flag(None, "no-fallback", "fail, rather than run rsync, when the remote has no xs-rs"),
    x_docs::Opt::flag(None, "require-pq", "refuse a connection without a post-quantum key exchange (or $XSYNC_REQUIRE_PQ=1)"),
    x_docs::Opt::value(None, "lanes", "N", "fix the xsh data lane count from 0 to 16 (default adaptive)"),
    x_docs::Opt::flag(None, "write-devices", "stream a raw or compressed image to a block device (Linux)"),
    x_docs::Opt::flag(None, "force-device", "allow a mounted, busy or non-removable target (Linux)"),
    x_docs::Opt::flag(None, "no-verify", "skip reading the written device back (Linux)"),
    x_docs::Opt::flag(None, "server", "speak the server side on stdin/stdout"),
    x_docs::Opt::flag(None, "browse", "serve a read-only browse session on stdin/stdout (file managers)"),
];

// These are mode-specific: for example, rsync's -x still means one filesystem.
#[cfg(test)]
const DOWNLOAD_OPTIONS: &[x_docs::Opt] = &[
    x_docs::Opt::flag(None, "download", "select HTTP(S) mode explicitly for an input list"),
    x_docs::Opt::value(Some('s'), "split", "N", "connections per HTTP(S) download (default 4)"),
    x_docs::Opt::value(Some('x'), "max-connection-per-server", "N", "cap the simultaneous connections to a server per download"),
    x_docs::Opt::value(None, "max-concurrent-downloads", "N", "simultaneous HTTP(S) files (default 4)"),
    x_docs::Opt::value(Some('k'), "min-split-size", "SIZE", "minimum HTTP range size in bytes (optional K, M or G)"),
    x_docs::Opt::flag(Some('c'), "continue", "resume HTTP(S) downloads from verified partial data (default on)"),
    x_docs::Opt::flag(None, "allow-overwrite", "allow HTTP(S) downloads to replace an existing regular file"),
    x_docs::Opt::value(Some('d'), "dir", "DIR", "download directory"),
    x_docs::Opt::value(Some('o'), "out", "NAME", "filename for a single download"),
    x_docs::Opt::value(Some('i'), "input-file", "LIST", "read one URL per line from LIST, or stdin with -"),
    x_docs::Opt::value(None, "checksum", "TYPE:HEX", "verify SHA-256, SHA-512 or BLAKE3 before publishing a download"),
    x_docs::Opt::value(None, "max-tries", "N", "attempts per HTTP request (default 3)"),
    x_docs::Opt::value(None, "retry-wait", "SEC", "delay between HTTP attempts (default 1 second)"),
    x_docs::Opt::value(None, "timeout", "SEC", "HTTP read and write timeout (default 30 seconds)"),
    x_docs::Opt::value(None, "connect-timeout", "SEC", "HTTP connection timeout (default 15 seconds)"),
    x_docs::Opt::value(None, "header", "K: V", "add an HTTP request header (repeatable)"),
    x_docs::Opt::value(None, "user-agent", "TEXT", "HTTP User-Agent"),
    x_docs::Opt::value(None, "referer", "URL", "HTTP Referer"),
];

#[cfg(test)]
mod docs_tests {
    use super::{DOWNLOAD_OPTIONS, HELP, OPTIONS};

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
        let all = [OPTIONS, DOWNLOAD_OPTIONS].concat();
        for opt in DOWNLOAD_OPTIONS {
            assert!(HELP.contains(&format!("--{}", opt.long.unwrap())));
        }
        let cmd = x_docs::command(
            "xs-rs",
            "copy files like rsync, faster, over ssh",
            "xs-rs [options] SRC... DEST\n       xs-rs [download options] HTTP_URL... [DEST]\n       xs-rs --download --input-file=LIST [DEST]\n       xs-rs --write-devices IMAGE /dev/DISK\n       xs-rs /dev/DISK BACKUP.img.zst\n       xs-rs --server",
            &all,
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
    fn file_size_limits_and_timestamp_options_round_trip_in_the_cpp_slots() {
        let args = ["-aOJ", "--inplace", "--max-size=1.5MiB", "--min-size=100", "src/", "host:dst"];
        let cli = cli::parse(args.into_iter().map(OsString::from).collect()).unwrap();
        let payload = client_hello(&cli, b'R', &["dst".into()], feature::CORE);
        let (version, hello) = read_hello(&payload).unwrap();
        assert_eq!(version, VERSION);
        assert_eq!(xs_wire::BOOL_OPTIONS[22..25], ["inplace", "omit_dir_times", "omit_link_times"]);
        assert_eq!(xs_wire::INT_OPTIONS[2..4], ["max_size", "min_size"]);
        assert!(hello.options.times && hello.options.omit_dir_times && hello.options.omit_link_times && hello.options.inplace);
        assert_eq!((hello.options.max_size, hello.options.min_size), (1_572_864, 100));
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
    fn the_layout_options_travel_after_the_paths() {
        let parse = |args: &[&str]| cli::parse(args.iter().map(OsString::from).collect()).unwrap();
        let cli = parse(&["-a", "--partial-dir=.p", "-T", "scratch", "--delay-updates", "src", "dst"]);
        let features = client_advertised(&cli.options, cli.verbose, b'R');
        assert_ne!(features & feature::LAYOUT, 0);
        let (_, hello) = read_hello(&client_hello(&cli, b'R', &[OsString::from("dst")], features)).unwrap();
        assert_eq!(hello.options.partial_dir.as_deref(), Some(&b".p"[..]));
        assert_eq!(hello.options.temp_dir.as_deref(), Some(std::path::Path::new("scratch")));
        assert!(hello.options.delay_updates && hello.options.partial && hello.options.append == 0);
        // A sending peer needs only --append, whose prefix it trusts or checks.
        assert_eq!(client_advertised(&cli.options, cli.verbose, b'S') & feature::LAYOUT, 0);
        let cli = parse(&["-a", "--append-verify", "src", "dst"]);
        let features = client_advertised(&cli.options, cli.verbose, b'S');
        let (_, hello) = read_hello(&client_hello(&cli, b'S', &[OsString::from("src")], features)).unwrap();
        assert_eq!(hello.options.append, 2);
        assert_eq!(missing_attribute_feature(&cli.options, features & !feature::LAYOUT, b'S'), Some("--append-verify"));
        let cli = parse(&["-a", "--backup-dir=old", "--suffix=.1", "--copy-dest=../prev", "src", "dst"]);
        let features = client_advertised(&cli.options, cli.verbose, b'R');
        assert_ne!(features & feature::LINK_DEST, 0);
        let (_, hello) = read_hello(&client_hello(&cli, b'R', &[OsString::from("dst")], features)).unwrap();
        assert!(hello.options.backup && hello.options.backup_suffix == b".1" && hello.options.alt_dest == 3);
        assert_eq!(hello.options.backup_dir.as_deref(), Some(std::path::Path::new("old")));
        assert_eq!(missing_attribute_feature(&cli.options, features & !feature::LINK_DEST, b'R'), Some("--copy-dest"));
        // --remove-source-files: both roles, and only when asked.
        for role in [b'R', b'S'] {
            let cli = parse(&["-a", "--remove-source-files", "src", "dst"]);
            let features = client_advertised(&cli.options, cli.verbose, role);
            assert_ne!(features & feature::REMOVE_SOURCE, 0);
            assert_eq!(
                missing_attribute_feature(&cli.options, features & !feature::REMOVE_SOURCE, role),
                Some("--remove-source-files")
            );
            let cli = parse(&["-a", "src", "dst"]);
            assert_eq!(client_advertised(&cli.options, cli.verbose, role) & feature::REMOVE_SOURCE, 0);
        }
        // --link-dest alone needs only the C++'s frame.
        let cli = parse(&["-a", "--link-dest=../prev", "src", "dst"]);
        let features = client_advertised(&cli.options, cli.verbose, b'R');
        assert_eq!(features & (feature::LAYOUT | feature::LINK_DEST), feature::LINK_DEST);
        assert_eq!(client_advertised(&cli.options, cli.verbose, b'S') & feature::LINK_DEST, 0);
        let cli = parse(&["-a", "src", "dst"]);
        assert_eq!(client_advertised(&cli.options, cli.verbose, b'R') & feature::LAYOUT, 0);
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

#[cfg(test)]
mod own_output_tests {
    use super::{named_component, nested_copy_warning, top_folder, with_suggestion};
    use std::path::Path;

    #[test]
    fn a_source_named_without_a_slash_is_copied_as_a_folder() {
        assert_eq!(named_component(b"a/photos"), Some(&b"photos"[..]));
        assert_eq!(named_component(b"photos/"), None);
        assert_eq!(named_component(b"."), None);
        assert_eq!(named_component(b"a/.."), None);
    }

    #[test]
    fn the_trailing_slash_trap_is_named_once() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("photos");
        let backup = root.path().join("backup/photos");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&backup).unwrap();
        let s = source.to_str().unwrap().as_bytes();
        let d = backup.to_str().unwrap().as_bytes();
        let warning = nested_copy_warning(s, true, d).unwrap();
        assert!(warning.contains("backup/photos/photos/"), "{warning}");
        assert!(warning.ends_with(&format!("write {}/", source.display())), "{warning}");
        // With the slash, to another name, or once the nested folder exists: nothing to say.
        assert!(nested_copy_warning(format!("{}/", source.display()).as_bytes(), true, d).is_none());
        assert!(nested_copy_warning(s, true, root.path().join("backup").to_str().unwrap().as_bytes()).is_none());
        std::fs::create_dir(backup.join("photos")).unwrap();
        assert!(nested_copy_warning(s, true, d).is_none());
    }

    #[test]
    fn the_closing_line_names_the_folder_written() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("dst/photos")).unwrap();
        std::fs::write(root.path().join("dst/one.txt"), b"x").unwrap();
        let dst = root.path().join("dst");
        let dst_text = dst.to_str().unwrap();
        let local = Some(dst.as_path());
        assert_eq!(top_folder(Some(b"photos"), false, false, dst_text.as_bytes(), local), Some(format!("{dst_text}/photos/")));
        assert_eq!(top_folder(Some(b"photos/"), false, false, dst_text.as_bytes(), local), Some(format!("{dst_text}/")));
        assert_eq!(top_folder(None, true, true, b"nas:backup/", None), Some("nas:backup/".into()));
        assert_eq!(top_folder(None, true, true, b"nas:", None), Some("nas:".into()));
        // One file to a file names no folder.
        let file = root.path().join("dst/one.txt");
        assert_eq!(top_folder(Some(b"a.txt"), true, false, file.to_str().unwrap().as_bytes(), Some(&file)), None);
        assert_eq!(top_folder(Some(b"/"), true, false, b"/", Some(Path::new("/"))), Some("/".into()));
    }

    #[test]
    fn an_unknown_option_gets_a_suggestion() {
        assert_eq!(with_suggestion("--exlude: unknown option".into()), "--exlude: unknown option (did you mean --exclude?)");
        assert_eq!(with_suggestion("--frob: unknown option".into()), "--frob: unknown option");
        assert_eq!(with_suggestion("--files-from needs a value".into()), "--files-from needs a value");
    }
}

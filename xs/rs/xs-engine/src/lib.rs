//! xs: a Linux client and server that speak the C++ xs version 4 stream.
//! The MVP carries regular files, directories, symlinks and FIFOs with modes
//! and nanosecond mtimes; unchanged files are compared on size and whole seconds.

/// Every message the engine prints on stderr: to a library run's sink (`api`), else to stderr as
/// std's `eprintln!` does. Defined before the modules, so that it is the `eprintln!` they see.
macro_rules! eprintln {
    ($($arg:tt)*) => {
        $crate::progress::stderr_line(&::std::format!($($arg)*))
    };
}

// A reader that stops early, as in `| head`, causes no panic.
#[macro_use(print, println)]
extern crate x_term;

mod acls;
mod after;
pub mod api;
mod archive;
mod awake;
mod background;
mod backup;
mod buffers;
mod charset;
mod ciphers;
mod cli;
mod complete;
mod compression;
mod config;
mod confirm;
mod context;
mod defaults;
mod delta;
mod describe;
mod device;
mod diff;
mod direct;
mod direct_secret;
mod disk_image;
mod download;
mod eject;
mod errors;
mod explain;
mod fake_super;
mod fallback;
mod ffi;
mod filter;
/// What the fuzz targets call (`xs/rs/fuzz`); only `cargo fuzz` and `fuzz.sh` build it.
#[cfg(fuzzing)]
pub mod fuzz;
mod help;
mod hints;
mod idmap;
mod immutable;
mod import;
pub mod inbox;
mod job_display;
mod journal;
mod listing;
mod live;
mod logfile;
mod many;
mod memory;
mod metrics;
mod mv;
mod output;
mod parallel;
mod perms;
mod places;
mod plan;
mod progress;
mod protocol;
mod receiver_sandbox;
mod reconnect;
mod registry;
mod relay;
mod release;
mod remote;
mod remote_glob;
mod resume;
mod rsync_options;
mod s3;
mod scan;
mod select;
mod signals;
mod source_guard;
mod sparse;
mod transfer;
mod transport;
mod trash;
mod tui;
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
use xs_wire::consts::extended;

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
        let count =
            cli.xsh_lanes.unwrap_or_else(
                || {
                    if cli.options.dry_run {
                        0
                    } else {
                        parallel::sender_jobs(cli.options.jobs).min(16)
                    }
                },
            );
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
                    if let Some(active) = std::num::NonZeroUsize::new(usize::from(active)).filter(|active| active.get() <= count)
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
            let fds: Vec<_> = streams
                .peer_send
                .iter()
                .chain(&streams.peer_recv)
                .chain(streams.peer_limit.iter())
                .map(AsRawFd::as_raw_fd)
                .collect();
            // SAFETY: the child only calls fcntl on descriptors the parent keeps open until spawn returns.
            unsafe {
                command.pre_exec(move || fds.iter().try_for_each(|&fd| ffi::inheritable(fd, true)));
            }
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
/// The `extended` feature bits this build has (`feature::EXTENDED`).
pub(crate) const EXTENDED_SUPPORTED: u64 = extended::ERROR_RECORDS
    | extended::FILE_DIGESTS
    | extended::LOCAL_COPY
    | extended::DIRECT_NEW
    | extended::MEMORY
    | extended::KEEP_LARGE
    | extended::DEVICE_NUMBERS
    | extended::FREE_SPACE
    | extended::MAKE_PARENTS
    | extended::FIT_DISK
    | extended::GITIGNORE
    | extended::AGE
    | extended::BLOCK_SIZE
    | extended::FUZZY
    | extended::RENAMES
    | extended::ID_MAPS
    | extended::SUPER
    | extended::NO_SUPER
    | extended::FAKE_SUPER
    | extended::TRASH
    | extended::VERIFY
    | extended::IGNORE_MISSING
    | extended::DELETE_MISSING
    | extended::NO_IMPLIED_DIRS
    | extended::ICONV
    | extended::BACKGROUND
    | extended::RATE_SCHEDULE
    | extended::DEDUP
    | extended::IMMUTABLE
    | if cfg!(target_os = "macos") { extended::MAC_ACLS } else { 0 };

/// `xs --version`'s line, which a server also gives in its HELLO answer (`feature::EXTENDED`).
pub fn version_line() -> String {
    format!("xs {} (protocol {}, git {})", env!("CARGO_PKG_VERSION"), VERSION, env!("XS_RS_GIT"))
}

/// The second of the day here, for a `--bwlimit` with times.
pub(crate) fn second_of_day() -> u32 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = ffi::broken_down(since.map_or(0, |since| since.as_secs() as i64));
    // A leap second is the last one once more.
    (now.hour * 3600 + now.minute * 60 + now.second.min(59)) as u32
}

/// The `extended` bits a client asks of a peer: what only `--progress=json` reports, and of a
/// receiver how to write files. `local` is a local copy's own peer.
fn client_extended(cli: &cli::Cli, local: bool, push: bool) -> u64 {
    let mut wanted = 0;
    // The client's display counts and groups them, and knows what to advise.
    if cli.progress_mode == progress::Mode::Json || !cli::as_rsync() {
        wanted |= extended::ERROR_RECORDS;
    }
    if cli.progress_mode == progress::Mode::Json {
        wanted |= extended::FILE_DIGESTS;
    }
    if local && push && transfer::suits_local_copy(&cli.options) {
        wanted |= extended::LOCAL_COPY;
    }
    if cli.options.filters.has_gitignore() {
        wanted |= extended::GITIGNORE;
    }
    if push && cli.options.age.is_some() {
        wanted |= extended::AGE;
    }
    if push && cli.options.ownership.maps() {
        wanted |= extended::ID_MAPS;
    }
    if let (true, Some(root)) = (push, cli.options.super_user) {
        wanted |= if root { extended::SUPER } else { extended::NO_SUPER };
    }
    if cli.remote_fake_super || (local && cli.options.fake_super) {
        wanted |= extended::FAKE_SUPER;
    }
    if push && cli.options.immutable {
        wanted |= extended::IMMUTABLE;
    }
    if push && cli.options.fuzzy {
        wanted |= extended::FUZZY;
    }
    if push && cli.options.detect_renames {
        wanted |= extended::RENAMES;
    }
    if push && cli.options.block_size != 0 {
        wanted |= extended::BLOCK_SIZE;
    }
    if push && cli.options.direct_new {
        wanted |= extended::DIRECT_NEW;
    }
    if cli.options.memory != 0 {
        wanted |= extended::MEMORY;
    }
    if cli.options.keep_large {
        wanted |= extended::KEEP_LARGE;
    }
    if cli.options.device_numbers {
        wanted |= extended::DEVICE_NUMBERS;
    }
    if push && cli.options.make_parents {
        wanted |= extended::MAKE_PARENTS;
    }
    if push && cli.options.fit_disk {
        wanted |= extended::FIT_DISK;
    }
    // A copy that shares the source's blocks takes no room to speak of.
    let shares = || {
        let (dest, sources) = cli.paths.split_last().expect("a copy has paths");
        !cli.options.no_clone && sources.iter().any(|source| device::shares_blocks(source.as_ref(), dest.as_ref()))
    };
    if push && cli.options.free_space && !(local && shares()) {
        wanted |= extended::FREE_SPACE;
    }
    if push && cli.options.trash_request.is_some() {
        wanted |= extended::TRASH;
    }
    if cli.options.verify.is_some() {
        wanted |= extended::VERIFY;
    }
    if !push && cli.options.missing_args == 1 {
        wanted |= extended::IGNORE_MISSING;
    }
    if cli.options.missing_args == 2 {
        wanted |= extended::DELETE_MISSING;
    }
    if cli.options.no_implied_dirs && cli.options.relative {
        wanted |= extended::NO_IMPLIED_DIRS;
    }
    if cli.options.iconv.is_some() {
        wanted |= extended::ICONV;
    }
    if cli.options.nice {
        wanted |= extended::BACKGROUND;
    }
    if cli.options.dedup {
        wanted |= extended::DEDUP;
    }
    if !push && cli.options.rates.is_some() {
        // A receiver sends next to nothing.
        wanted |= extended::RATE_SCHEDULE;
    }
    if cli.options.want_mac_acls {
        // The other end tells from this which sort of ACL it is sent.
        wanted |= extended::MAC_ACLS;
    }
    wanted
}

/// The `extended` bits a server has. Only a local copy's peer reads the paths it is told to,
/// and not from inside a sandbox, which hides them.
/// Nor does one that shares its process, or whose sandbox is up, change its priority.
fn server_extended(local_peer: bool, sandboxed: bool) -> u64 {
    let mut supported = EXTENDED_SUPPORTED;
    if !local_peer || sandboxed {
        supported &= !extended::LOCAL_COPY;
    }
    if sandboxed || context::with(|context| context.library) {
        supported &= !extended::BACKGROUND;
    }
    supported
}

/// Starts of large files that wait for the next run (`Options::keeps_large`) are neither sent
/// as files of the source's nor taken by `--delete`, until their directory goes.
fn kept_starts_stay(options: &mut Options, sending: bool) {
    if options.keeps_large() {
        let mut rule = if sending { b"H ".to_vec() } else { b"Pp ".to_vec() };
        rule.extend_from_slice(protocol::KEEP_LARGE_DIR);
        rule.push(b'/');
        let _ = options.filters.add_filter(&rule);
    }
}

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
    | feature::ACL_POSIX
    | feature::PROGRESS_ACK
    | feature::DELETE_AFTER
    | feature::EXECUTABILITY
    | feature::ATIMES
    | if ffi::HAS_CRTIMES { feature::CRTIMES } else { 0 }
    | if ffi::HAS_FILE_FLAGS { feature::FILEFLAGS } else { 0 }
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
    | feature::DIR_PARTS
    | feature::DELETE_GUARD
    | feature::EXTENDED
    | feature::BLAKE3;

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

/// `--delete`'s guards go to a receiving peer that deletes (`feature::DELETE_GUARD`).
fn delete_guard_wanted(options: &Options, role: u8) -> bool {
    role == b'R' && options.del && (options.max_delete_share.is_some() || options.refuse_unrelated)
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
    if !options.blake3 {
        features &= !feature::BLAKE3;
    }
    if !options.compress {
        features &= !feature::COMPRESS_POLICY;
    }
    if !options.ownership.requested() {
        features &= !feature::CHOWN;
    }
    if !options.output_enabled(verbose) {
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
    if !options.fileflags {
        features &= !feature::FILEFLAGS;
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
    if !delete_guard_wanted(options, role) {
        features &= !feature::DELETE_GUARD;
    }
    // Both ends act on it, whichever sends.
    if !options.remove_source {
        features &= !feature::REMOVE_SOURCE;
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

/// What an `s3://` address may be part of: a push of sources on one computer into it, or a pull of
/// it alone, into a directory or another such address.
fn object_store_usage(cli: &cli::Cli, specs: &[cli::RemoteSpec]) -> Result<(), String> {
    let objects: Vec<bool> = cli.paths.iter().map(|path| cli::object_url(path)).collect();
    let last = objects.len() - 1;
    if cli.options.list_only {
        if last != 0 {
            return Err("list one s3:// address at a time: xs s3://BUCKET/PREFIX/".into());
        }
    } else if last == 0 {
        return Err("an s3:// address needs a local source or destination".into());
    }
    if specs.iter().any(|spec| spec.xsh || spec.iroh) {
        return Err(
            "an s3:// address can be copied to or from a local path, a host reached over ssh, or another s3:// address".into()
        );
    }
    if cli.options.list_only {
        // One address, and nothing is written.
    } else if objects[last] {
        if cli.options.inplace {
            return Err("--inplace needs a filesystem destination".into());
        }
        if cli.trash {
            return Err("--trash needs a filesystem destination; a bucket can keep versions of its own".into());
        }
        if last != 1 && objects[..last].iter().any(|&object| object) {
            return Err("copy from one s3:// address at a time: xs s3://BUCKET/PREFIX/ DEST".into());
        }
    } else if last != 1 || !objects[0] {
        return Err("copy from one s3:// address at a time: xs s3://BUCKET/PREFIX/ DEST".into());
    }
    if cli.options.blake3 {
        return Err("--checksum-choice=blake3 does not work with an s3:// address: the checksums there are xxh128".into());
    }
    if cli.options.immutable {
        return Err("--immutable does not work with an s3:// address: nothing there checks what arrives".into());
    }
    if cli.options.filters.has_gitignore() && (objects[0] || cli.options.del) {
        return Err("--gitignore does not work with a copy from s3://, or with --delete there".into());
    }
    if cli.iconv.is_some() {
        return Err("--iconv does not work with an s3:// address: names there are UTF-8".into());
    }
    if cli.options.files_from_set && !cli.options.relative && objects[0] {
        return Err("--no-relative does not work with --files-from and a copy from s3://".into());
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
    } else if options.crtimes && features & feature::CRTIMES == 0 {
        Some("--crtimes")
    } else if options.fileflags && features & feature::FILEFLAGS == 0 {
        Some("--fileflags")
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
    } else if delete_guard_wanted(options, role) && features & feature::DELETE_GUARD == 0 {
        Some(if options.refuse_unrelated { "xs mirror's guards" } else { "--max-delete with a share (N%)" })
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

/// Features whose setup comes before the destination's name, or is answered.
const DEST_AFTER_CONFIG: u64 = feature::LIST
    | feature::JOURNAL
    | feature::DEST_INDEX
    | feature::FILES_FROM
    | feature::LINK_DEST
    | feature::DIRECT_TCP
    | feature::DIRECT_RELAY;

fn read_hello(payload: &[u8]) -> io::Result<(u64, Hello)> {
    let mut d = Decoder::new(payload);
    if d.raw(MAGIC.len()).map_err(protocol::decode_err)? != MAGIC {
        return protocol::bad("protocol error: bad hello from client");
    }
    let version = d.var().map_err(protocol::decode_err)?;
    let role = d.byte().map_err(protocol::decode_err)?;
    if version != VERSION {
        return Ok((version, Hello { role, features: 0, options: Options::default(), paths: Vec::new() }));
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
        filters.add_filter(&rule).map_err(|error| {
            io::Error::new(io::ErrorKind::InvalidData, format!("protocol error: bad filter rule from client: {error}"))
        })?;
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
            // As rsync, a name that only looks like a pattern is that name.
            Ok(_) if std::fs::symlink_metadata(&path).is_ok() => {
                remaining = remaining.saturating_sub(remote_glob::charge(&path));
                sources.push(path);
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
    ffi::widen_pipe(input.as_raw_fd());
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
        let text = if hello.role != b'S' {
            "protocol error: listing requires sender role"
        } else {
            "protocol error: ACL metadata is not valid for listing"
        };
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
    hello.options.fileflags = features & feature::FILEFLAGS != 0;
    hello.options.open_noatime = features & feature::OPEN_NOATIME != 0;
    hello.options.fsync = features & feature::FSYNC != 0;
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
    if features & feature::EXTENDED != 0 {
        answer.var(server_extended(server_options.local_peer, sandbox_root.is_some())).str(version_line());
    }
    xs_wire::write_frame(&mut writer, frame_type::HELLO, &answer.bytes)?;
    // The sender lists nothing before it knows the destination. It is told now if nothing in the
    // configuration can change that or is answered: a round trip less. Older clients read on
    // until this frame and find it as well.
    if hello.role == b'R' && sandbox_root.is_none() && !server_options.object_store && features & DEST_AFTER_CONFIG == 0 {
        let path =
            std::path::PathBuf::from(OsString::from_vec(cli::expand_home(hello.paths.first().map_or(b".", Vec::as_slice))));
        if let Ok(identity) = source_guard::destination_payload(&path, None) {
            xs_wire::write_frame(&mut writer, frame_type::DEST, &identity)?;
            hello.options.dest_told = true;
        }
    }
    writer.flush()?;
    control.note_write(true);
    if let Err((code, text)) = read_configuration(&mut input, &mut writer, &mut hello.options, features, hello.role, &control) {
        write_message(&mut writer, msg_kind::FATAL, code as u64, &text)?;
        writer.flush()?;
        return Ok(code);
    }
    // Whatever the client asked for, only what was offered.
    hello.options.extended &= server_extended(server_options.local_peer, sandbox_root.is_some());
    hello.options.direct_new = hello.options.extended & extended::DIRECT_NEW != 0;
    if hello.options.extended & extended::BACKGROUND != 0 {
        background::enter();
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
    if hello.options.verify.is_some() && !(hello.options.dry_run && features & feature::REMOVE_SOURCE != 0) {
        write_message(&mut writer, msg_kind::FATAL, 2, "protocol error: a check that is not one")?;
        writer.flush()?;
        return Ok(2);
    }
    kept_starts_stay(&mut hello.options, hello.role == b'S');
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
    let dest = (hello.role == b'R').then(|| cli::expand_home(hello.paths.first().map_or(b".".as_slice(), Vec::as_slice)));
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
        return if list_only {
            transfer::objstore::list(writer, &hello.options, features, url, control)
        } else if hello.role == b'R' {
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
        run_receiver(&mut input, writer, &hello.options, features, &dest, control, None, data_streams(direct_streams, features).1)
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
                    "xs: --direct: cannot listen on {}: {}",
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
    let request = direct::encode_request(streams, cli.options.direct_port);
    match xs_wire::write_frame(output, frame_type::DIRECT_REQUEST, &request).and_then(|()| output.flush()) {
        // It refused the configuration, and closed: what it said follows.
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => return Err(error),
        _ => {}
    }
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
                    "xs: --direct: file data on {streams} TCP connections to {} ({})",
                    address.map_or_else(String::new, |a| a.to_string()),
                    suite.name(),
                );
            }
            Ok(Ok(direct_streams))
        }
        Err(text) => {
            if cli.verbose >= 0 {
                eprintln!("xs: --direct: {text}; file data stays on ssh");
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
    let beside =
        std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.join("xsh"))).filter(|path| path.is_file());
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

/// Starts a peer: its remote shell, or the local `xs --server`. In a library run it gets a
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
    /// An `s3://` address, kept by a server on this computer (F12).
    Objects,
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
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Err(io::Error::new(error.kind(), "xsh transfers need xsh beside xs or on PATH, or named in XS_XSH_BIN"))
        }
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
        PeerTransport::Local | PeerTransport::Objects => {
            let program = match context::with(|context| context.library.then(|| context.program.clone())) {
                Some(Some(program)) => program,
                Some(None) => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "a local copy needs the xs program as its peer: name it with Transfer::program",
                    ))
                }
                None => std::env::current_exe()?,
            };
            let mut command = Command::new(program);
            // An object store (F12) pushes and pulls as a remote server does: no --local-peer.
            command.arg("--server").arg(if matches!(selected, PeerTransport::Objects) {
                "--object-store"
            } else {
                "--local-peer"
            });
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
        Some(program) if cli.remote_sudo => {
            command.arg(OsString::from_vec(remote::sudo_command(program)));
        }
        Some(program) => {
            command.arg(program);
        }
        None => {
            let lookup = remote::lookup_command(std::env::var_os("XSYNC_REMOTE_PATH").as_deref(), cli.remote_sudo);
            command.arg(OsString::from_vec(lookup));
        }
    }
    command.arg("--server");
    if helper && cli.verbose < 0 {
        command.env("XS_HELPER_QUIET", "1");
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
            "iroh: addresses need xs-helper: build it (cargo build --release -p xs-helper) and put it beside xs or on PATH, or name it in XS_HELPER",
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
    // A failure says it each time; a copy that rsync can do instead, once for each host.
    let hint = !fallback::enabled(cli) || hints::first_install_hint(host);
    let host = String::from_utf8_lossy(host);
    let reason = match &cli.rsync_path {
        Some(program) => format!("the remote program {} was not found on {host}", program.to_string_lossy()),
        None if hint => format!("xs is not installed on {host} (install it with: xs --install {host})"),
        None => format!("xs is not installed on {host}"),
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
    let text = progress::summary(cli.summary_level(cli.verbose), false, cli.human > 0);
    progress::ui_write(false, text.as_bytes());
    logfile::totals(&progress::summary(cli.summary_level(cli.verbose_given), false, cli.human > 0));
}

/// One server this client talks to, once it has answered the HELLO.
struct Peer {
    /// The server's `extended` bits and `--version` line (`feature::EXTENDED`); whether it
    /// is this program as a local copy's peer.
    extended: u64,
    remote_version: Option<String>,
    local: bool,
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
    let local = matches!(selected, PeerTransport::Local | PeerTransport::Objects);
    let push = role == b'R';
    let hello = client_hello(cli, role, paths, advertised);
    let list_only = cli.options.list_only;
    transport::begin_peer();
    let (mut child, transport_report) = match spawn_peer(cli, host, selected) {
        Ok(child) => child,
        // rsync's "error in IPC code".
        Err(error) if ssh && matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) => {
            let shell = remote::shell_words(cli).into_iter().next().unwrap_or_default();
            eprintln!("xs: Failed to exec {}: {}", shell.to_string_lossy(), errors::describe(&error));
            return Ok(Err(14));
        }
        // What --require-pq cannot enforce: refused before connecting.
        Err(error) if error.kind() == io::ErrorKind::Unsupported => {
            eprintln!("xs: {error}");
            return Ok(Err(4));
        }
        Err(error) => return Err(error),
    };
    let control = Arc::new(IoControl::new());
    control.configure(0, cli.options.timeout, false);
    let _watchdog = Watchdog::spawn(control.clone());
    let stdout = child.stdout.take().unwrap();
    ffi::widen_pipe(std::os::unix::io::AsRawFd::as_raw_fd(&stdout));
    let stdout = StoppableInput { inner: progress::Counted(stdout), control: control.clone() };
    let direct_setup = advertised & (feature::DIRECT_TCP | feature::DIRECT_RELAY) != 0;
    let mut input = ActivityReader::new(WireInput::new(stdout, 256 << 10, direct_setup), control.clone());
    let mut output = BufWriter::new(progress::Counted(child.stdin.take().unwrap()));
    if let Err(error) = xs_wire::write_frame(&mut output, frame_type::HELLO, &hello).and_then(|()| output.flush()) {
        // It ended before it read this. What it said, or its exit status, tells why: see below.
        if error.kind() != io::ErrorKind::BrokenPipe {
            child.wait()?;
            return Err(error);
        }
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
                    eprintln!("xs: {reason}");
                    return Ok(Err(4));
                }
            }
            if ssh {
                // As rsync: a stream error, or the shell's own status when that is higher
                // (ssh's 255).
                let side = if push { "sender" } else { "Receiver" };
                eprintln!("xs: connection unexpectedly closed (0 bytes received so far) [{side}]");
                hints::no_connection(cli, host);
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
                        eprintln!("xs: {}", message.text);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(Err(message.code as i32));
                }
                if !message.text.is_empty() {
                    eprintln!("xs: {}", message.text);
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
        eprintln!("xs: protocol version mismatch: client {VERSION}, server {version}");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(2));
    }
    let features = d.var().map_err(protocol::decode_err)? & advertised;
    // feature::EXTENDED: the server's second word and its build.
    let (extended, remote_version) = if features & feature::EXTENDED != 0 {
        let word = d.var().map_err(protocol::decode_err)?;
        let line = d.str().map_err(protocol::decode_err)?;
        (word, Some(String::from_utf8_lossy(line).into_owned()))
    } else {
        (0, None)
    };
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
                eprintln!("xs: {reason}");
                let _ = child.kill();
                let _ = child.wait();
                return Ok(Err(4));
            }
        } else if cli.verbose >= 0 {
            if let Some(warning) = transport::classical_warning(&name) {
                progress::eprint(&format!("xs: {warning}"));
            }
        }
    }
    if let Some(sink) = context::with(|context| context.connection_sink.clone()) {
        if let Some(transport) = transport::info() {
            sink(&transport);
        }
    }
    if cli.options.dry_run && push && features & feature::DRY_RUN == 0 {
        // A receiver without the bit (xs 0.1.0, or C++ xs) cannot be told apart from one
        // that ignores the dry_run option and writes, so nothing is sent.
        eprintln!("xs: the receiving xs does not confirm dry-run support; refusing -n rather than risk writing (upgrade xs on the receiving side)");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if cli.options.dry_run && push && cli.verbose >= 0 && features & feature::PROGRESS_ACK == 0 {
        eprintln!("xs: peer does not support dry-run transfer totals (use --quiet to omit the summary)");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if cli.options.direct && features & feature::DIRECT_TCP == 0 && cli.verbose >= 0 {
        eprintln!("xs: --direct: the server cannot offer it (it needs xs with --direct support, reached over ssh); file data stays on ssh");
    }
    if cli.options.dest_index && push && !list_only && features & feature::DEST_INDEX == 0 {
        eprintln!("xs: the receiving side keeps no index (it needs xs with --dest-index support); listing everything");
    }
    if let Some(option) = missing_attribute_feature(&cli.options, features, role).filter(|_| !list_only) {
        eprintln!("xs: peer does not support {option}");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if !list_only && cli.options.hard_links && features & feature::HLINK == 0 {
        eprintln!("xs: peer does not support hard-link preservation");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if !list_only && cli.options.ownership.requested() && features & feature::CHOWN == 0 {
        eprintln!("xs: peer does not support --chown");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if !list_only
        && !cli.options.numeric_ids
        && (cli.options.owner || cli.options.group || cli.options.ownership.requested())
        && features & feature::IDMAP == 0
    {
        eprintln!("xs: peer does not support user/group name mapping (use --numeric-ids)");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if (cli.options.bwlimit != 0 || cli.options.rates.is_some() || cli.options.timeout != 0)
        && features & feature::IO_CONTROL == 0
    {
        eprintln!("xs: peer does not support bandwidth limits and idle timeouts");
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
        eprintln!("xs: peer does not support --skip-compress");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if list_only && features & feature::LIST == 0 {
        // An older server: rsync can list it, with the arguments as they were given.
        let _ = child.kill();
        let _ = child.wait();
        let stdin = (cli.files_from.as_deref() == Some(OsStr::new("-"))).then_some(files_content);
        return Ok(Err(fallback::list_with_rsync(cli, "peer does not support source listing", 4, stdin)));
    }
    if cli.options.files_from_set && features & feature::FILES_FROM == 0 {
        eprintln!("xs: peer does not support --files-from");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if cli.options.relative && features & feature::RELATIVE == 0 {
        eprintln!("xs: peer does not support --relative");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if cli.options.prune_empty && features & feature::PRUNE_EMPTY == 0 {
        eprintln!("xs: peer does not support --prune-empty-dirs");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if cli.options.filters.needs_extended() && features & feature::FILTERS == 0 {
        eprintln!("xs: peer does not support extended filters");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if features & feature::XATTR_STREAM != 0 && features & feature::XATTRS == 0 {
        eprintln!("xs: protocol error: xattr streaming requires xattr metadata");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(2));
    }
    if !list_only && cli.options.xattrs != 0 && features & feature::XATTRS == 0 {
        eprintln!("xs: peer does not support --xattrs");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if features & feature::XATTRS != 0 && features & feature::XATTR_STREAM == 0 {
        eprintln!("xs: peer does not support streamed --xattrs");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    if !list_only && cli.options.acls && features & acls::NATIVE_ACL == 0 {
        eprintln!("xs: peer does not support the required ACL style");
        let _ = child.kill();
        let _ = child.wait();
        return Ok(Err(4));
    }
    Ok(Ok(Peer { extended, remote_version, local, child, control, watchdog: _watchdog, input, output, features }))
}

/// `-A` between two ends that keep ACLs of different kinds copies none, and says so.
fn warn_other_acls(cli: &cli::Cli) {
    if cli.options.acls && cli.verbose >= 0 {
        crate::progress::eprint(
            "xs: warning: ACLs are not copied: a Mac's go only to a Mac, and need a recent xs on every computer in the copy",
        );
    }
}

/// Send the server the configuration frames `features` calls for, as the client with
/// `role`. `Err` is the exit code when the server refused, said already.
fn configure_peer(peer: &mut Peer, cli: &mut cli::Cli, role: u8, files_content: &[u8]) -> io::Result<Result<(), i32>> {
    match send_configuration(peer, cli, role, files_content) {
        // It refused what it had read so far, and closed. What it said tells why.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(Err(last_word(peer, role)?)),
        result => result,
    }
}

/// Why a server that stopped listening did so, said, and the code to end with.
fn last_word(peer: &mut Peer, role: u8) -> io::Result<i32> {
    peer.control.request_stop_after(transfer::LAST_WORD);
    while let Ok(Some(frame)) = protocol::read_checked(&mut peer.input, true, peer.features) {
        if frame.kind != frame_type::MSG {
            continue;
        }
        if let Some(code) = transfer::msg_code(&frame)? {
            peer.stop();
            return Ok(code);
        }
    }
    peer.stop();
    Ok(transfer::connection_closed(if role == b'R' { "sender" } else { "receiver" }))
}

fn send_configuration(peer: &mut Peer, cli: &mut cli::Cli, role: u8, files_content: &[u8]) -> io::Result<Result<(), i32>> {
    let push = role == b'R';
    // --require-version and --require-same-version (XDO-05.3): before anything is written.
    if let Some(required) = cli.require_version.as_ref().filter(|_| !peer.local) {
        if let Err(reason) = required.check(peer.remote_version.as_deref(), &version_line()) {
            eprintln!("xs: {reason}");
            peer.stop();
            return Ok(Err(cli::DIFFERENT_BUILD));
        }
    }
    if !peer.local {
        progress::set_remote_version(peer.remote_version.clone());
    }
    if push && cli.options.direct_new && peer.extended & extended::DIRECT_NEW == 0 {
        eprintln!("xs: peer does not support --no-atomic");
        peer.stop();
        return Ok(Err(4));
    }
    let needs = [
        (push && cli.options.trash_request.is_some(), extended::TRASH, "--trash"),
        // Asked before the copy too, which would otherwise be for nothing.
        (cli.moving.is_some(), extended::VERIFY, "xs mv"),
        (cli.options.filters.has_gitignore(), extended::GITIGNORE, "--gitignore"),
        (push && cli.options.immutable, extended::IMMUTABLE, "--immutable"),
        (push && cli.options.age.is_some(), extended::AGE, "--newer-than and --older-than"),
        (push && cli.options.ownership.maps(), extended::ID_MAPS, "--usermap and --groupmap"),
        (cli.remote_fake_super, extended::FAKE_SUPER, "--fake-super"),
        (!push && cli.options.missing_args == 1, extended::IGNORE_MISSING, "--ignore-missing-args"),
        (cli.options.iconv.is_some(), extended::ICONV, "--iconv"),
        (cli.options.missing_args == 2, extended::DELETE_MISSING, "--delete-missing-args"),
        (cli.options.no_implied_dirs && cli.options.relative, extended::NO_IMPLIED_DIRS, "--no-implied-dirs"),
        (push && cli.options.super_user.is_some(), extended::SUPER | extended::NO_SUPER, "--super"),
    ];
    let blake3 = cli.options.blake3 && peer.features & feature::BLAKE3 == 0;
    let missing = needs.iter().find(|(wanted, bit, _)| *wanted && peer.extended & bit == 0).map(|(_, _, what)| *what);
    if let Some(what) = missing.or(blake3.then_some("--checksum-choice=blake3")) {
        eprintln!("xs: the xs at the other end does not know {what}: install this version there too (xs --install HOST)");
        peer.stop();
        return Ok(Err(4));
    }
    if cli.options.memory != 0 && peer.extended & extended::MEMORY == 0 && cli.verbose >= 0 {
        progress::eprint("xs: warning: the other end does not know --memory; it applies to this end only");
    }
    if cli.options.nice && peer.extended & extended::BACKGROUND == 0 && cli.verbose >= 0 {
        progress::eprint("xs: warning: the other end does not know --nice; it applies to this end only");
    }
    if !push && cli.options.rates.is_some() && peer.extended & extended::RATE_SCHEDULE == 0 && cli.verbose >= 0 {
        progress::eprint("xs: warning: the other end does not know a --bwlimit with times and keeps to the rate of now");
    }
    if push && cli.options.block_size != 0 && peer.extended & extended::BLOCK_SIZE == 0 && cli.verbose >= 0 {
        progress::eprint("xs: warning: the other end does not know --block-size and chooses the size itself");
    }
    if push && cli.options.fuzzy && peer.extended & extended::FUZZY == 0 && cli.verbose >= 0 {
        progress::eprint("xs: warning: the other end does not know --fuzzy, so new files are sent whole");
    }
    if cli.options.dedup && peer.extended & extended::DEDUP == 0 && cli.verbose >= 0 {
        progress::eprint("xs: warning: the other end does not know --dedup, so files that are the same are each sent");
    }
    if push && cli.options.detect_renames && peer.extended & extended::RENAMES == 0 && cli.verbose >= 0 {
        progress::eprint("xs: warning: the other end does not know --detect-renames, so moved files are sent again");
    }
    let local = peer.local;
    let Peer { child, control, input, output, features, extended: server_extended, .. } = peer;
    let features = *features;
    if features & feature::DELTA_SEED != 0 {
        let seed = std::num::NonZeroU64::new(cli.options.delta_seed)
            .ok_or_else(|| io::Error::other("missing negotiated delta checksum seed"))?;
        let config = Config::DeltaSeed(seed).encode();
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        control.note_write(true);
    }
    if features & feature::EXTENDED != 0 {
        // Of a Mac's ACLs, a client that is none passes on what one Mac has for another.
        let wanted = client_extended(cli, local, push) & (EXTENDED_SUPPORTED | extended::MAC_ACLS);
        cli.options.foreign_acls = (*server_extended ^ EXTENDED_SUPPORTED) & extended::MAC_ACLS != 0;
        cli.options.extended = wanted & *server_extended;
        // From here on, what this peer agreed to.
        *server_extended = cli.options.extended;
        kept_starts_stay(&mut cli.options, push);
        // An older peer would not expect the value that follows this bit.
        let wanted = if *server_extended & extended::MEMORY != 0 { wanted } else { wanted & !extended::MEMORY };
        let memory = (wanted & extended::MEMORY != 0).then_some(cli.options.memory);
        // Nor this one's.
        let wanted = if *server_extended & extended::BLOCK_SIZE != 0 { wanted } else { wanted & !extended::BLOCK_SIZE };
        let block = (wanted & extended::BLOCK_SIZE != 0).then_some(u64::from(cli.options.block_size));
        let maps = (wanted & extended::ID_MAPS != 0)
            .then(|| (cli.options.ownership.user_map.clone(), cli.options.ownership.group_map.clone()));
        // Of --trash and xs mv, the peer has what is asked for: checked above.
        let trash = cli.options.trash_request.as_ref().filter(|_| wanted & extended::TRASH != 0);
        let run = cli.options.verify.as_ref().or(trash).map(|run| run.text().into_bytes());
        // As with --memory, an older peer would not expect what follows this bit.
        let wanted = if *server_extended & extended::RATE_SCHEDULE != 0 { wanted } else { wanted & !extended::RATE_SCHEDULE };
        let rates = cli.options.rates.as_ref().filter(|_| wanted & extended::RATE_SCHEDULE != 0);
        let config = Config::Extended {
            word: wanted,
            memory,
            age: cli.options.age.filter(|_| wanted & extended::AGE != 0),
            block,
            maps,
            run,
            charset: cli.options.peer_iconv.clone().filter(|_| wanted & extended::ICONV != 0),
            rates: rates.map(|rates| (u64::from(second_of_day()), rates.text().as_bytes().to_vec())),
        }
        .encode();
        xs_wire::write_frame(output, config.kind, &config.payload)?;
        output.flush()?;
        control.note_write(true);
    }
    if features & feature::IO_CONTROL != 0 {
        let config = Config::Io { bwlimit: cli.options.bwlimit, timeout: u64::from(cli.options.timeout) }.encode();
        control.configure(cli.options.bwlimit, cli.options.timeout, true);
        if let Some(rates) = &cli.options.rates {
            control.follow(rates.clone(), second_of_day());
        }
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
                eprintln!("xs: {}", message.text);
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
                            eprintln!("xs: {}", message.text);
                        }
                        let _ = child.kill();
                        let _ = child.wait();
                        return Ok(Err(message.code as i32));
                    }
                    _ => return protocol::bad("protocol error: malformed files-from data"),
                }
            }
            // A push sends what the list names.
            if let Some((own, far)) = charset::far(&cli.options) {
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
            eprintln!("xs: filter configuration exceeds 1 MiB");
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
    if features & feature::DELETE_GUARD != 0 {
        let config =
            Config::DeleteGuard { share: cli.options.max_delete_share, unrelated: cli.options.refuse_unrelated }.encode();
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
    if cli.remote_sudo
        || cli.rsh.is_some()
        || cli.rsync_path.is_some()
        || cli.ssh_port.is_some()
        || cli.ip_version != 0
        || std::env::var_os("XSYNC_RSH").is_some()
        || std::env::var_os("RSYNC_RSH").is_some()
    {
        return Ok(HostTransport::Ssh);
    }
    let host = specs[remote[0]].host.as_slice();
    if host.is_empty()
        || host.starts_with(b"-")
        || !host.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        || remote.iter().any(|&i| {
            specs[i].host != host
                || !cli.paths[i]
                    .as_bytes()
                    .strip_prefix(host)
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
    progress::eprint_code(30, "xs: remote peer timed out in data send/receive");
    30
}

pub(crate) fn run_client(cli: &mut cli::Cli) -> io::Result<i32> {
    if cli.old_args && cli.paths.iter().any(|path| cli::parse_remote(path).remote) {
        progress::stderr_line("xs: --old-args: xs gives the remote side its paths as they are; use one argument for each path");
        return Ok(1);
    }
    context::with(|context| context.all_to_stderr.store(cli.all_to_stderr, std::sync::atomic::Ordering::Relaxed));
    if let Some(when) = cli.stop_at {
        signals::stop_at(when);
    }
    if let Some((own, far)) = &cli.iconv {
        let own = charset::resolve(own);
        if let Err(text) = charset::check(&own) {
            eprintln!("xs: {text}");
            return Ok(4);
        }
        cli.options.iconv = Some(own);
        cli.options.peer_iconv = Some(far.clone());
    }
    if cli.watch && !cli.watch_child {
        return watch::run(cli);
    }
    if let Some(attempts) = cli.reconnect.filter(|_| !cli.reconnect_child) {
        return reconnect::run(cli, attempts);
    }
    if cli.require_version.is_some() {
        // rsync cannot say which build it is.
        cli.fallback = Some(false);
    }
    if cli.watch_child || cli.mirror || cli.chosen || after::asked(cli) || cli.options.trash_request.is_some() {
        // rsync knows neither --watch nor a run of only some directories: a watch's run
        // fails instead, and its first run says how to install xs on the peer. Nor does
        // it have xs mirror's guards or a trash folder. And without --only, --gitignore and
        // the like it would copy, and delete, more than was asked for.
        cli.fallback = Some(false);
    }
    let list_only = cli.options.list_only;
    // As rsync: munged links are only harmless while their prefix leads nowhere.
    if cli.options.munge_links && std::path::Path::new("/rsyncd-munged").is_dir() {
        progress::stderr_line("xs: Symlink munging is unsafe when a /rsyncd-munged/ directory exists.");
        return Ok(4);
    }
    if cli.paths.len() < 2 && !(list_only && !cli.paths.is_empty()) {
        crate::progress::stderr_line("xs: usage: xs [options] SRC... DEST");
        return Ok(1);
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
    if let Some(why) = tui::unusable().filter(|_| cli.tui) {
        progress::stderr_line(&format!("xs: {why}"));
        return Ok(1);
    }
    if let Some(address) = cli.metrics {
        match metrics::serve(address) {
            Ok(at) if address.port() == 0 => progress::eprint(&format!("xs: the counts are at http://{at}/metrics")),
            Ok(_) => {}
            Err(error) => {
                progress::stderr_line(&format!("xs: --metrics: {address}: {}", errors::describe(&error)));
                return Ok(10);
            }
        }
    }
    if progress_on && cli.progress_mode == progress::Mode::Json {
        // XDO-02: `start` and `done` however the run ends, a connection that never opened included.
        progress::want_json(cli.options.dry_run);
    }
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
            eprintln!("xs: failed to open files-from file {path}: {}", errors::describe(&error));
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
    if let Some(name) = &cli.daemon_only {
        let verb = if name == "contimeout" { "connecting to" } else { "accessing" };
        eprintln!("xs: The --{name} option may only be used when {verb} an rsync daemon.");
        return Ok(1);
    }
    if let Some((host, _)) = &cli.files_from_remote {
        if local {
            eprintln!("xs: --files-from cannot be remote when the transfer is local");
            return Ok(1);
        }
        if !host.is_empty() && remote_indices.iter().any(|&i| &specs[i].host != host) {
            eprintln!("xs: --files-from hostname is not the same as the transfer hostname");
            return Ok(1);
        }
    }
    if cli.options.del && !cli.options.recursive && !cli.options.dir_requested && !list_only {
        eprintln!("xs: --delete does not work without --recursive (-r) or --dirs (-d).");
        return Ok(1);
    }
    if !local && !list_only && !specs.last().is_some_and(|spec| spec.remote) {
        // As rsync: a pull has one far side, and every source is on it.
        let sources = &specs[..specs.len() - 1];
        if let Some(at) = sources.iter().position(|spec| !spec.remote) {
            eprintln!("xs: Unexpected local arg: {}", cli.paths[at].to_string_lossy());
            eprintln!("xs: If arg is a remote file/dir, prefix it with a colon (:).");
            return Ok(1);
        }
        if sources.iter().any(|spec| !spec.host.is_empty() && spec.host != sources[0].host) {
            eprintln!("xs: All source args must come from the same machine.");
            return Ok(1);
        }
    }
    let xsh = remote_indices.iter().any(|&i| specs[i].xsh);
    if xsh {
        let host = &specs[remote_indices[0]].host;
        if host.is_empty() || remote_indices.iter().any(|&i| !specs[i].xsh || &specs[i].host != host) {
            eprintln!("xs: xsh: addresses need one paired peer (xsh:PEER/PATH)");
            return Ok(1);
        }
        if cli.rsh.is_some() || cli.rsync_path.is_some() {
            eprintln!("xs: xsh: addresses use the xsh service; leave out -e and --rsync-path");
            return Ok(1);
        }
        if !list_only && remote_indices.len() > 1 && specs.last().is_some_and(|spec| spec.remote) {
            eprintln!("xs: xsh: transfers need a local source or destination");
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
            let code = listing::local(&cli.paths, &cli.options, &listing_printer(cli))?;
            listing_summary(cli);
            return Ok(code);
        }
        if remote_indices.len() != specs.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a listing's sources must be all local or all remote"));
        }
    }
    // F12: an s3:// end is served by `xs --server --object-store`, started here.
    let object_store = cli.paths.iter().any(|path| cli::object_url(path));
    if object_store {
        if transport::require_pq(cli, &[]) {
            eprintln!("xs: --require-pq is supported for SSH and iroh transfers; the S3 transport cannot enforce it");
            return Ok(4);
        }
        if let Err(text) = object_store_usage(cli, &specs) {
            eprintln!("xs: {text}");
            return Ok(1);
        }
        // rsync has no way to reach a bucket.
        cli.fallback = Some(false);
        cli.options.object_store = true;
        cli.options.dest_index = false;
        if cli.mirror {
            // A bucket keeps no hard links, ACLs or xattrs; xs mirror asks for them only
            // where they can be kept.
            cli.options.hard_links = false;
            cli.options.acls = false;
            cli.options.xattrs = 0;
        }
        if cli.options.direct {
            if cli.verbose >= 0 {
                eprintln!("xs: --direct is for a remote host over ssh; ignored for an s3:// address");
            }
            cli.options.direct = false;
        }
    }
    // F11: both ends on other hosts. rsync refuses this; relay.rs runs one server on each.
    // So does an s3:// address with another, or with a host.
    let between_hosts = !list_only && remote_indices.len() > 1 && specs.last().is_some_and(|spec| spec.remote);
    let push = !list_only && !between_hosts && (local || remote_indices.iter().all(|&i| i + 1 == cli.paths.len()));
    // `iroh:ID/PATH` (F8): xs-helper carries the session, so there is no remote shell to name
    // and no rsync to fall back to.
    let iroh = remote_indices.iter().any(|&i| specs[i].iroh);
    if iroh {
        if remote_indices.iter().any(|&i| !specs[i].iroh || specs[i].host.is_empty()) {
            eprintln!("xs: an iroh: address needs the peer's ID (iroh:ID/PATH), and cannot be mixed with other hosts");
            return Ok(1);
        }
        if cli.rsh.is_some() {
            eprintln!("xs: iroh: addresses use xs-helper as their transport; leave out -e");
            return Ok(1);
        }
        cli.fallback = Some(false);
    }
    if between_hosts {
        if cli.iconv.is_some() {
            eprintln!("xs: --iconv needs one side on this computer");
            return Ok(1);
        }
        if cli.xsh_lanes.is_some() {
            eprintln!("xs: --lanes needs one local endpoint and one xsh peer");
            return Ok(1);
        }
        if cli.options.journal || cli.watch_batch.is_some() {
            eprintln!("xs: --journal and --watch run on the source's host: run them there, as a push");
            return Ok(1);
        }
        if cli.options.dest_index && (cli.options.atimes > 0 || cli.options.crtimes || cli.options.fileflags) {
            eprintln!("xs: --dest-index does not work with -U (--atimes), -N (--crtimes) or --fileflags");
            return Ok(1);
        }
        if cli.options.direct && iroh {
            if cli.verbose >= 0 {
                eprintln!("xs: --direct is for hosts reached over ssh; ignored for iroh: addresses");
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
    if cli.options.dest_index && (cli.options.atimes > 0 || cli.options.crtimes || cli.options.fileflags) && !list_only {
        // Access times change whenever a file is read: an index cannot keep them.
        eprintln!("xs: --dest-index does not work with -U (--atimes), -N (--crtimes) or --fileflags");
        return Ok(1);
    }
    if cli.options.journal && !list_only {
        if let Err(text) = journal_usage(cli, push) {
            eprintln!("xs: {text}");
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
                eprintln!("xs: {}: {}", file.to_string_lossy(), errors::describe(&error));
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
        eprintln!("xs: --lanes needs an xsh peer");
        return Ok(1);
    }
    let selected = if object_store {
        PeerTransport::Objects
    } else if local {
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
            eprintln!("xs: --direct is for a remote host over ssh; ignored for {reason}");
        }
        cli.options.direct = false;
    }
    if matches!(selected, PeerTransport::Xsh) {
        DataStreams::for_xsh(cli, list_only)?;
    } else if !matches!(
        selected,
        PeerTransport::Local | PeerTransport::Objects | PeerTransport::Xsh | PeerTransport::ConnectedXsh(_)
    ) {
        DataStreams::for_client()?;
    }
    // Paths and the list go to the far side whole, in its charset.
    let to_far = |text: &[u8]| match charset::far(&cli.options).filter(|_| !local) {
        Some((own, far)) => charset::between(own, far, text),
        None => text.to_vec(),
    };
    let hello_paths: Vec<OsString> = remote_paths.iter().map(|p| OsString::from_vec(to_far(p))).collect();
    let files_content = if push { files_content } else { to_far(&files_content) };

    let advertised = client_advertised(&cli.options, cli.verbose, role);
    let mut peer = match open_peer(cli, &host, selected, role, &hello_paths, advertised, &files_content)? {
        Ok(peer) => peer,
        Err(code) => return Ok(code),
    };
    cli.options.delta_seed = delta::session_seed(peer.features).inspect_err(|_| peer.stop())?;
    if !list_only && (peer.extended ^ EXTENDED_SUPPORTED) & extended::MAC_ACLS != 0 {
        warn_other_acls(cli);
    }
    if let Err(code) = configure_peer(&mut peer, cli, role, &files_content)? {
        return Ok(code);
    }
    let Peer { mut child, control, watchdog: _watchdog, mut input, mut output, features, .. } = peer;
    let mut direct_streams = direct::Streams::default();
    if !list_only && features & feature::DIRECT_TCP != 0 {
        match request_direct(&mut input, &mut output, cli, features, control.keepalive_enabled(), push)? {
            Ok(streams) => direct_streams = streams,
            Err(message) => {
                if !message.text.is_empty() {
                    eprintln!("xs: {}", message.text);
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
        let code = listing::receive(&mut input, &cli.options, features, &listing_printer(cli));
        drop(output);
        // LIST_END is the last thing a server says.
        let trailing = code.is_ok() && input.read(&mut [0u8]).is_ok_and(|read| read > 0);
        drop(input);
        if trailing {
            let _ = child.kill();
            let _ = child.wait();
            eprintln!("xs: protocol error: data after listing completion");
            return Ok(2);
        }
        let status = child.wait()?;
        if xsh && status.code() == Some(30) {
            return Ok(peer_timeout());
        }
        let mut code = code?;
        if code == 0 && status.code() != Some(0) {
            code = status.code().unwrap_or(12);
            eprintln!("xs: remote shell exited after listing with code {code}");
        }
        listing_summary(cli);
        return Ok(code);
    }
    if !push {
        if let Err(text) = cli.options.ownership.init() {
            eprintln!("xs: {text}");
            let _ = child.kill();
            let _ = child.wait();
            return Ok(1);
        }
        if cli.options.cvs_exclude {
            cli.options.filters.keep_cvs_ignored();
        }
    }

    let shows = |topic| cli.verbose >= 0 && cli.options.info.at(topic, cli.verbose) > 0;
    if shows(rsync_options::Topic::Flist) {
        let line: &[u8] = if push { b"sending incremental file list\n" } else { b"receiving incremental file list\n" };
        progress::ui_write(false, line);
    }
    if shows(rsync_options::Topic::DebugDeltasum) {
        let delta = features & feature::DELTA != 0;
        let line = if delta {
            "delta-transmission enabled\n"
        } else {
            "delta-transmission disabled for local transfer or --whole-file\n"
        };
        progress::ui_write(false, line.as_bytes());
    }
    let mut events = output::Output::new(&cli.options, cli.verbose);
    if !push {
        events.set_destination(std::path::Path::new(OsStr::from_bytes(&local_dest)));
    }
    // A push's bar follows what the receiver acknowledges as written.
    progress::stats().acknowledged.store(push && features & feature::PROGRESS_ACK != 0, std::sync::atomic::Ordering::Relaxed);
    let ceiling = if cli.options.rates.is_some() { control.rate_limit() } else { cli.options.bwlimit };
    context::with(|context| context.live.attach(&control, !push, ceiling));
    if progress_on {
        progress::start(progress::Settings {
            mode: cli.progress_mode,
            pushing: push,
            compress: cli.options.compress,
            dry_run: cli.options.dry_run,
            full_screen: cli.full_screen_title(),
        });
    }
    cli.options.all_types = features & feature::ALL_TYPES != 0;
    let (data_out, data_in) = data_streams(direct_streams, features);
    let waited = control.clone();
    let mut result = if push {
        drop(data_in);
        run_sender(&mut input, output, &cli.options, features, &local_sources, control, Some(&mut events), data_out)
    } else {
        drop(data_out);
        run_receiver(&mut input, output, &cli.options, features, &local_dest, control, Some(&mut events), data_in)
    };
    events.flush();
    drop(input);
    // DONE settles a successful transfer without another round trip. On failure,
    // the connector's timeout status is more specific than a broken engine pipe.
    if !matches!(result, Ok(0)) || cli.options.verify.is_some() {
        if waited.gave_up() {
            // It neither listened, nor spoke, nor ended.
            let _ = child.kill();
        }
        let status = child.wait()?;
        if matches!(result, Ok(0)) && !push {
            // What a source at the other end could not remove, only that end knows.
            result = Ok(status.code().unwrap_or(12));
        }
        if status.code() == Some(30) && (matches!(result, Ok(12)) || xsh && matches!(result, Ok(2) | Err(_))) {
            result = Ok(peer_timeout());
        }
    }
    let finished = matches!(result, Ok(0 | 23 | 24 | 25));
    if own_terminal {
        let dest_given = cli.paths.last().unwrap().as_bytes();
        let local_dest_path = (local || !push).then(|| std::path::Path::new(OsStr::from_bytes(&local_dest)));
        if let Some(folder) = top_folder(source_path.as_deref(), local || push, cli.paths.len() > 2, dest_given, local_dest_path)
        {
            progress::written_into(folder);
        }
    }
    if progress_on {
        progress::stop(finished, exit_code(&result));
    }
    if finished {
        let text = progress::summary(cli.summary_level(cli.verbose), cli.options.dry_run, cli.human > 0);
        progress::ui_write(false, text.as_bytes());
        logfile::totals(&progress::summary(cli.summary_level(cli.verbose_given), cli.options.dry_run, cli.human > 0));
    }
    if matches!(result, Ok(0))
        && !progress::json()
        && context::with(|context| context.synced.load(std::sync::atomic::Ordering::Relaxed))
    {
        output::info("Synced. Safe to unplug.");
    }
    result
}

/// Prints the page for language models, docs/llm/xs.md. rsync has no such option.
pub(crate) const HELP_LLM: &str = "--help-llm";

/// `xs`: the whole program, as the `xs` binary and the `xcalibur` multicall binary run it.
pub fn main() {
    buffers::limit_arenas();
    if complete::run(&std::env::args_os().skip(1).collect::<Vec<_>>()) {
        return;
    }
    let args = defaults::expand(std::env::args_os().skip(1).collect()).unwrap_or_else(|text| {
        eprintln!("xs: {text}");
        std::process::exit(1)
    });
    // A browse session (xxplorer's remote view) has its own protocol and nothing else to parse.
    #[cfg(unix)]
    if args.len() == 1 && args[0] == xs_browse::OPTION {
        std::process::exit(xs_browse::server::serve_stdio());
    }
    if args.len() == 1 && args[0] == HELP_LLM && !cli::as_rsync() {
        std::process::exit(x_term::llm::print(include_str!("../../../../docs/llm/xs.md")));
    }
    // The far end of `xs backup`. It outlives a signal, to finish what it has begun.
    if args.first().is_some_and(|arg| arg == backup::KEEPER) {
        std::process::exit(backup::keeper::serve(&args[1..]));
    }
    if args.first().is_some_and(|arg| arg == trash::KEEPER) {
        std::process::exit(trash::keeper::serve(&args[1..]));
    }
    let flags = || args.iter().take_while(|arg| *arg != "--");
    let sandbox_requested = flags().any(|arg| arg == "--receiver-sandbox" || arg.as_bytes().starts_with(b"--receiver-sandbox="));
    let server_mode = args.iter().any(|arg| arg == "--server");
    // The sandbox receiver installs its signal thread after joining its namespace.
    // Other modes keep signal handling even while options read from a pipe.
    if !sandbox_requested {
        signals::install(server_mode);
    }
    // Reading the umask sets it for a moment: done here, no other thread can create a file
    // under the wrong mask meanwhile.
    ffi::current_umask();
    if args.first().is_some_and(|arg| arg == "backup") {
        let code = backup::run(&args[1..]);
        transport::finish();
        std::process::exit(code);
    }
    let command = args.first().and_then(|arg| arg.to_str()).filter(|_| !cli::as_rsync());
    let run: Option<fn(&[OsString]) -> i32> = match command {
        Some("mv") => Some(mv::run),
        Some("import") => Some(import::run),
        Some("trash") => Some(trash::run),
        Some("undo") => Some(trash::undo),
        Some("help") => Some(help::run),
        Some("diff") => Some(diff::run),
        Some("get") => Some(many::run),
        Some("place") => Some(places::run),
        Some("pack") => Some(archive::run_pack),
        Some("unpack") => Some(archive::run_unpack),
        _ => None,
    };
    if let Some(run) = run {
        let code = run(&args[1..]);
        transport::finish();
        std::process::exit(code);
    }
    if !server_mode {
        if let Some(code) = describe::run(&args).or_else(|| explain::run(&args)).or_else(|| plan::run(&args)) {
            transport::finish();
            std::process::exit(code);
        }
    }
    let confirmed = if server_mode { None } else { confirm::run(&args) };
    let args = match confirmed {
        None => args.clone(),
        Some(Ok(rest)) => {
            defaults::set(&rest);
            rest
        }
        Some(Err(code)) => std::process::exit(code),
    };
    let parsed = cli::parse(args.clone());
    if sandbox_requested && parsed.as_ref().is_ok_and(|cli| cli.receiver_sandbox.is_none()) {
        signals::install(server_mode);
    }
    let http = flags().any(|arg| arg == "--download")
        || match &parsed {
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
            eprintln!("xs: {}", with_suggestion(message));
            std::process::exit(code);
        }
    };
    if cli.help {
        println!("{HELP}");
        return;
    }
    if let Some(text) = &cli.help_text {
        print!("{text}");
        return;
    }
    if cli.version {
        println!("{}", version_line());
        return;
    }
    if cli.upgrade {
        let code = remote::upgrade(&cli).unwrap_or_else(|error| {
            eprintln!("xs: {error}");
            11
        });
        std::process::exit(code);
    }
    if let Some(host) = cli.install.clone() {
        let code = transport::load_pq_defaults(&mut cli)
            .and_then(|()| remote::install(&cli, &host, cli.options.force))
            .unwrap_or_else(|error| {
                eprintln!("xs: {error}");
                11
            });
        std::process::exit(code);
    }
    if cli.skip_list {
        print!("{}", select::list());
        return;
    }
    if let Err(text) = select::check_only(&cli) {
        eprintln!("xs: {text}");
        std::process::exit(1);
    }
    if let Err(text) = eject::usage(&cli) {
        eprintln!("xs: {text}");
        std::process::exit(1);
    }
    if !cli.server {
        if let Some(code) = disk_image::run(&cli) {
            std::process::exit(code);
        }
    }
    if let Err(text) = after::usage(&cli) {
        eprintln!("xs: {text}");
        std::process::exit(1);
    }
    if !cli.server {
        if cli.options.nice {
            background::enter();
        }
        awake::keep(&cli);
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
    if let Err(error) = &result {
        eprintln!("xs: {error}");
    }
    let mut code = exit_code(&result);
    if !cli.server {
        if code == 0 {
            code = after::then(&cli);
        }
        if code == 0 {
            code = eject::run(&cli);
        }
        progress::complete(code);
        hints::say(&cli);
        after::notify(&cli, code);
    }
    std::process::exit(code);
}

/// The status a run's result exits with: a protocol error 2, what cannot be asked 1, any other
/// error 12.
fn exit_code(result: &io::Result<i32>) -> i32 {
    match result {
        Ok(code) => *code,
        Err(error) if error.kind() == io::ErrorKind::InvalidData => 2,
        Err(error) if error.kind() == io::ErrorKind::InvalidInput && error.raw_os_error().is_none() => 1,
        Err(_) => 12,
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
        "xs: this copies {source} into {}/, a folder inside one of the same name; to copy what is in {source}, write {source}/",
        nested.display()
    ))
}

/// The folder a transfer wrote into, as the user named it, for the closing line (UX-U1): the
/// source's own folder inside the destination, or the destination when the contents went
/// there. None for one file copied to a file.
fn top_folder(
    source: Option<&[u8]>,
    source_local: bool,
    many: bool,
    dest: &[u8],
    local_dest: Option<&std::path::Path>,
) -> Option<String> {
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
        None => {
            many || dest.ends_with(b"/")
                || source.is_some_and(|source| source_local && std::path::Path::new(OsStr::from_bytes(source)).is_dir())
        }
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

/// `xs --help`. Each option here is in [`OPTIONS`], which the man page is made from.
const HELP: &str = "xs: a Rust xs speaking the version 4 stream

usage: xs [options] SRC... DEST
       xs mirror [options] SRC/ DST/
       xs backup [options] SRC... DST (xs backup --help)
       xs mv [options] SRC... DST (xs mv --help)
       xs import [options] SRC... DST (xs import --help)
       xs trash list|restore|empty DST (xs trash --help)
       xs undo DST (xs undo --help)
       xs diff [options] A B (xs diff --help)
       xs get [options] HOST:PATH... FOLDER (xs get --help)
       xs pack [options] SRC... [HOST:]ARCHIVE (xs pack --help)
       xs unpack [options] [HOST:]ARCHIVE FOLDER (xs unpack --help)
       xs place add NAME PLACE | list | remove NAME
       xs help examples | xs help OPTION
       xs [download options] HTTP_URL... [DEST]
       xs --download --input-file=LIST [DEST]
       xs --write-devices IMAGE /dev/DISK
       xs /dev/DISK BACKUP.img.zst
       xs --server
       xs --browse
       xs --help-llm

  -a, --archive             archive mode
  -n, --dry-run             show what would change and write nothing
      --safe-links          skip symlinks whose targets leave the transfer root
      --inplace             update existing regular files in place, preserving hardlinks
      --no-clone            write a local copy's bytes anew, instead of sharing large
                            files' storage where the filesystem can clone them
      --plan=FILE           save what the copy would do in FILE, and change nothing else
      --apply=FILE          do what the plan in FILE says, unless either side changed since
      --explain=PATH        say whether the copy would send this file, and why, and change
                            nothing
      --explain-cmd         say in words what the command would do, and do nothing
      --no-mkpath           stop if the destination's parent folder is missing, rather
                            than create it and say so
      --gitignore           leave out what the source's .gitignore files name, in each
                            folder as git does
      --no-git-dir          leave out .git too
      --skip=SET,...        leave out a named set: junk, caches, build or your own;
                            --skip=list shows what is in each
      --only=PATH,...       copy only these paths inside the source, in their places
  -B, --block-size=SIZE     compare changed files in blocks of SIZE, 1K to 256K (default:
                            by the size of the file)
  -y, --fuzzy               compare a new file with one of a similar name in its folder
      --detect-renames      do not send large files (over 1M) again that were only moved:
                            compare each with one of the same size and time elsewhere in DST
      --dedup               send large files (over 512K) with the same contents once; the
                            others are made from it in DST, sharing its space where possible
      --immutable           for files that never change once they are written: skip each name
                            that is in DST, whatever its time or size, and check a new file
                            whose name is 64 hex digits against them, its BLAKE3
      --checksum-choice=NAME  blake3, for -c, --partial and rebuilt files, which stands up to
                            files made to collide; or xxh128 (the default), xxh3, auto
  -4, --ipv4; -6, --ipv6    connect over IPv4 or IPv6 only (ssh)
      --port=PORT           the port of the remote ssh server
      --contimeout=SECONDS  give up connecting over ssh after this long
      --stop-after=MINUTES  stop the copy after so long, as Ctrl-C does (exit 30); the same
                            command goes on from there
      --stop-at=TIME        stop it at a time of day (23:30) or a date (2026-12-31T23:59)
      --ignore-missing-args  go on without a source that is not there, rather than fail;
                            --delete-missing-args also deletes it at the destination
      --no-implied-dirs     with -R, leave the folders on the way to a source as they are at
                            the destination, or make them with default attributes
      --iconv=LOCAL,REMOTE  convert file names between two charsets, such as utf-8,latin1
      --info=NAME[N],...    choose what is said; --info=help lists the names
      --stderr=MODE         errors or all: write everything to standard error
      --newer-than=WHEN     copy only files changed since WHEN: an age (90min, 12h, 7d, 2w,
                            6mo, 1y) or a date (2026-12-01)
      --older-than=WHEN     copy only files last changed before WHEN
      --eject               unmount the destination's removable disk after a copy
                            without errors
      --snapshot-dest[=NAME]  after a copy without errors, take a snapshot of the ZFS
                            dataset that received it, called NAME and the time
      --then=COMMAND        after a copy without errors, run COMMAND on the computer that
                            received it; --then-if-changed only if the copy changed files
      --notify[=COMMAND]    say on the desktop when the run has ended, or run COMMAND with
                            $XS_EXIT, $XS_SUMMARY and $XS_DEST
      --tui                 show the copy on the whole terminal, with keys to hold it and to
                            change its rate and the number of its workers
      --metrics=[ADDRESS:]PORT  answer http://ADDRESS:PORT/metrics with how far the copy is, for
                            Prometheus; only to this computer without an ADDRESS
      --allow-sleep         let this computer sleep during a long copy
      --nice                give way to other programs, at the processors and the disks of
                            both ends
      --remote-sudo         run the other end as root, where sudo needs no password for it
      --usermap=FROM:TO,... give files of some owners to others; --groupmap for groups
      --fake-super          keep owners, set-id bits and devices in an attribute of each
                            file, for a destination without root
  -M, --remote-option=OPT   give --fake-super or --super to the other end only
      --no-defaults         ignore ~/.config/xsync/config and $XSYNC_OPTS, whose options
                            go before the command line's
      --confirm             say how much would be copied and how much room there is, and
                            ask before starting
      --reconnect[=N]       when the connection of a remote copy is lost, connect again and
                            go on, giving up after N failures in a row (default 12)
      --memory=SIZE         keep each end's buffers within SIZE, at least 32M
                            (default: up to 128M, less when memory is short)
      --no-atomic           write a large new file under its own name, not under a
                            temporary one until it is whole
      --append[-verify]     send only what a shorter destination file lacks (and check
                            what it has first)
      --no-partial          leave nothing of a large file (64M or more) whose copy stops;
                            without this its start waits in .xs-partial for the next run
      --partial-dir=DIR     keep an interrupted file in DIR and resume from it, also after
                            a crash
      --delay-updates       put every updated file in place at the end
  -T, --temp-dir=DIR        write temporary files in DIR
      --link-dest=DIR       hard-link files that match those in DIR (an earlier
                            snapshot); --compare-dest leaves them out, --copy-dest
                            copies them from there
  -b, --backup              keep replaced and deleted files as NAME~ (--suffix), or
                            in --backup-dir=DIR
      --trash               move files that are replaced or deleted into DST/.xs-trash,
                            from where xs undo or xs trash puts them back
      --remove-source-files remove each source file once the destination has it
                            (sent, or already up to date); directories stay
      --max-delete=N%       with --delete, delete nothing when more than N% of the
                            destination would go (--max-delete=N caps the count)
  -j, --jobs=N              worker threads or connections per download (default 4)
  -z, --compress            zstd frames
      --no-auto-compress    pushing without -z, never compress (by default a pushing
                            client compresses while the link is slower than compression)
      --direct              over ssh, send file data on sealed TCP connections of its
                            own; hosts.toml can ask for it (direct = true under
                            [host.xs]), and --no-direct turns it off
  -e COMMAND                remote shell (or $XSYNC_RSH, $RSYNC_RSH)
      --rsync-path=P        remote program (default: xs-rs, then $XSYNC_REMOTE_PATH,
                            then xs, each on the PATH or in ~/.local/bin)
      --progress[=WHEN]     the live display; =json writes the suite's NDJSON events
                            to stderr (docs/events.md); =never turns it off
      --install HOST        install or upgrade HOST:~/.local/bin/xs
      --upgrade             install the latest signed release over this executable
      --force               with --install or --upgrade, permit a downgrade
      --insecure-mirror     with --install or --upgrade, allow a signed HTTP or file mirror
      --receiver-sandbox=ROOT
                            confine a Linux filesystem --server receiver to ROOT
      --no-fallback         fail, rather than run rsync, when the remote has no xs
      --require-same-version
                            refuse a remote that is not this build, before writing (exit 15)
      --require-version=COMMIT
                            refuse a remote not built from git COMMIT (7+ hex digits)
      --require-pq          refuse a connection without a post-quantum key exchange
                            (or $XSYNC_REQUIRE_PQ=1)
      --lanes=N             fix the xsh data lane count (0 to use QUIC control only, default adaptive)
      --server              speak the server side on stdin/stdout
      --browse              serve a read-only browse session on stdin/stdout (file managers)
      --help-llm            print how to use xs, written for a language model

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
/// checks that the parser takes each one and that `--help` lists it. xs takes rsync's other
/// options too (see the man page's DESCRIPTION).
#[cfg(test)]
const OPTIONS: &[x_docs::Opt] = &[
    x_docs::Opt::flag(Some('a'), "archive", "archive mode"),
    x_docs::Opt::flag(Some('n'), "dry-run", "show what would change and write nothing"),
    x_docs::Opt::flag(None, "safe-links", "skip symlinks whose targets leave the transfer root"),
    x_docs::Opt::flag(None, "inplace", "update existing regular files in place, preserving hardlinks"),
    x_docs::Opt::flag(None, "no-clone", "write a local copy's bytes anew, instead of sharing large files' storage where the filesystem can clone them"),
    x_docs::Opt::value(None, "plan", "FILE", "save what the copy would do in FILE, and change nothing else"),
    x_docs::Opt::value(None, "apply", "FILE", "do what the plan in FILE says, unless either side changed since"),
    x_docs::Opt::value(None, "explain", "PATH", "say whether the copy would send this file, and why, and change nothing"),
    x_docs::Opt::flag(None, "explain-cmd", "say in words what the command would do, and do nothing"),
    x_docs::Opt::flag(None, "no-mkpath", "stop if the destination's parent folder is missing, rather than create it and say so"),
    x_docs::Opt::flag(None, "gitignore", "leave out what the source's .gitignore files name, in each folder as git does"),
    x_docs::Opt::flag(None, "no-git-dir", "leave out .git too"),
    x_docs::Opt::value(None, "skip", "SET,...", "leave out a named set: junk, caches, build or your own; `list` shows them"),
    x_docs::Opt::value(None, "only", "PATH,...", "copy only these paths inside the source, in their places"),
    x_docs::Opt::value(Some('B'), "block-size", "SIZE", "compare changed files in blocks of SIZE, 1K to 256K"),
    x_docs::Opt::flag(Some('y'), "fuzzy", "compare a new file with one of a similar name in its folder"),
    x_docs::Opt::flag(None, "dedup", "send large files (over 512K) with the same contents once, and make the others from it there"),
    x_docs::Opt::flag(None, "immutable", "skip names that are there, and check a new file named after its BLAKE3 against it"),
    x_docs::Opt::flag(None, "detect-renames", "do not send large files (over 1M) again that were only moved in the source"),
    x_docs::Opt::value(None, "checksum-choice", "NAME", "blake3, which stands up to files made to collide, or xxh128 (the default), xxh3 or auto"),
    x_docs::Opt::flag(Some('4'), "ipv4", "connect over IPv4 only (ssh)"),
    x_docs::Opt::flag(Some('6'), "ipv6", "connect over IPv6 only (ssh)"),
    x_docs::Opt::value(None, "port", "PORT", "the port of the remote ssh server"),
    x_docs::Opt::value(None, "contimeout", "SECONDS", "give up connecting over ssh after this long"),
    x_docs::Opt::value(None, "stop-after", "MINUTES", "stop the copy after so long, as Ctrl-C does (exit 30); the same command goes on from there"),
    x_docs::Opt::value(None, "stop-at", "TIME", "stop the copy at a time of day such as 23:30, or a date such as 2026-12-31T23:59"),
    x_docs::Opt::flag(None, "ignore-missing-args", "go on without a source that is not there, rather than fail"),
    x_docs::Opt::flag(None, "delete-missing-args", "as --ignore-missing-args, and delete it at the destination"),
    x_docs::Opt::flag(None, "no-implied-dirs", "with -R, leave the folders on the way to a source as they are at the destination"),
    x_docs::Opt::value(None, "iconv", "LOCAL,REMOTE", "convert file names between two charsets, such as utf-8,latin1"),
    x_docs::Opt::value(None, "info", "NAME[N],...", "choose what is said; `help` lists the names"),
    x_docs::Opt::value(None, "stderr", "MODE", "errors, or all to write everything to standard error"),
    x_docs::Opt::value(None, "newer-than", "WHEN", "copy only files changed since WHEN: an age such as 7d, or a date"),
    x_docs::Opt::value(None, "older-than", "WHEN", "copy only files last changed before WHEN"),
    x_docs::Opt { optional: true, ..x_docs::Opt::value(None, "snapshot-dest", "NAME", "after a copy without errors, take a snapshot of the ZFS dataset that received it, called NAME and the time") },
    x_docs::Opt::value(None, "then", "COMMAND", "after a copy without errors, run COMMAND on the computer that received it"),
    x_docs::Opt::value(None, "then-if-changed", "COMMAND", "as --then, if the copy changed files"),
    x_docs::Opt::flag(None, "notify", "say on the desktop when the run has ended, or run COMMAND"),
    x_docs::Opt::flag(None, "tui", "show the copy on the whole terminal, with keys to hold it and to change its rate and the number of its workers"),
    x_docs::Opt::value(None, "metrics", "[ADDRESS:]PORT", "answer http://ADDRESS:PORT/metrics with how far the copy is, for Prometheus"),
    x_docs::Opt::flag(None, "allow-sleep", "let this computer sleep during a long copy"),
    x_docs::Opt::flag(None, "nice", "give way to other programs, at the processors and the disks of both ends"),
    x_docs::Opt::flag(None, "remote-sudo", "run the other end as root, where sudo needs no password for it"),
    x_docs::Opt::value(None, "usermap", "FROM:TO,...", "give files of some owners to others"),
    x_docs::Opt::value(None, "groupmap", "FROM:TO,...", "give files of some groups to others"),
    x_docs::Opt::flag(None, "fake-super", "keep owners, set-id bits and devices in an attribute of each file"),
    x_docs::Opt::value(Some('M'), "remote-option", "OPTION", "give --fake-super or --super to the other end only"),
    x_docs::Opt::flag(None, "eject", "unmount the destination's removable disk after a copy without errors"),
    x_docs::Opt::flag(None, "no-defaults", "ignore ~/.config/xsync/config and $XSYNC_OPTS, whose options go before the command line's"),
    x_docs::Opt::flag(None, "confirm", "say how much would be copied and how much room there is, and ask before starting"),
    x_docs::Opt {
        short: None,
        long: Some("reconnect"),
        value: Some("N"),
        optional: true,
        help: "when the connection of a remote copy is lost, connect again and go on, giving up after N failures in a row (default 12)",
        aliases: &[],
    },
    x_docs::Opt::value(None, "memory", "SIZE", "keep each end's buffers within SIZE, at least 32M (default: up to 128M, less when memory is short)"),
    x_docs::Opt::flag(None, "no-atomic", "write a large new file under its own name, not under a temporary one until it is whole"),
    x_docs::Opt::flag(None, "trash", "move files that are replaced or deleted into DST/.xs-trash, from where xs undo or xs trash puts them back"),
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
    x_docs::Opt::value(None, "rsync-path", "P", "remote program (default: xs-rs, then $XSYNC_REMOTE_PATH, then xs, each on the PATH or in ~/.local/bin)"),
    x_docs::Opt {
        short: None,
        long: Some("progress"),
        value: Some("WHEN"),
        optional: true,
        help: "the live display; =json writes the suite's NDJSON events to stderr (docs/events.md); =never turns it off",
        aliases: &[],
    },
    x_docs::Opt::value(None, "install", "HOST", "install or upgrade HOST:~/.local/bin/xs"),
    x_docs::Opt::flag(None, "upgrade", "install the latest signed release over this executable"),
    x_docs::Opt::flag(None, "force", "with --install or --upgrade, permit a downgrade"),
    x_docs::Opt::flag(None, "insecure-mirror", "with --install or --upgrade, allow a signed HTTP or file mirror"),
    x_docs::Opt::value(None, "receiver-sandbox", "ROOT", "confine a Linux filesystem --server receiver to ROOT"),
    x_docs::Opt::flag(None, "no-fallback", "fail, rather than run rsync, when the remote has no xs"),
    x_docs::Opt::flag(None, "require-same-version", "refuse a remote that is not this build, before writing (exit 15)"),
    x_docs::Opt::value(None, "require-version", "COMMIT", "refuse a remote not built from git COMMIT (7+ hex digits)"),
    x_docs::Opt::flag(None, "require-pq", "refuse a connection without a post-quantum key exchange (or $XSYNC_REQUIRE_PQ=1)"),
    x_docs::Opt::value(None, "lanes", "N", "fix the xsh data lane count from 0 to 16 (default adaptive)"),
    x_docs::Opt::flag(None, "write-devices", "stream a raw or compressed image to a block device (Linux)"),
    x_docs::Opt::flag(None, "force-device", "allow a mounted, busy or non-removable target (Linux)"),
    x_docs::Opt::flag(None, "no-verify", "skip reading the written device back (Linux)"),
    x_docs::Opt::flag(None, "server", "speak the server side on stdin/stdout"),
    x_docs::Opt::flag(None, "browse", "serve a read-only browse session on stdin/stdout (file managers)"),
    x_docs::Opt::flag(None, "help-llm", "print how to use xs, written for a language model"),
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

    /// docs/features.md says what works: the parser takes those options, and refuses those the
    /// document's last section names (XS-N2).
    #[test]
    fn the_feature_list_follows_the_parser() {
        let text = include_str!("../../../docs/features.md");
        let (works, refused) = text.split_once("## 17. Not supported").unwrap();
        let options = |cell: &str| -> Vec<String> {
            let quoted = cell.split('`').skip(1).step_by(2).map(str::to_string);
            quoted.filter(|word| word.starts_with('-')).collect()
        };
        let known = |word: &str| {
            let parse = |args: &[&str]| crate::cli::parse(args.iter().map(Into::into).collect());
            let bare = word.split(['=', '[', ' ']).next().unwrap();
            let tries: [&[&str]; 3] = [&[bare, "src/", "dst/"], &[bare, "1", "src/", "dst/"], &[word, "src/", "dst/"]];
            // Left out on this platform is not unknown.
            tries.iter().any(|args| match parse(args) {
                Err(error) => !error.contains("unknown option") && !error.contains("is not supported by"),
                Ok(_) => true,
            })
        };
        let mut seen = 0;
        for row in works.lines().filter(|line| line.starts_with("| ")) {
            let cells: Vec<&str> = row.split(" | ").collect();
            let works = cells.get(2).is_some_and(|status| status.starts_with("Available") || status.starts_with("Partial"));
            // Options of the suite's other commands are not xs's.
            if !works || cells[1].contains("`xs backup") || cells[1].contains("`xs-helper") {
                continue;
            }
            for option in options(cells[1]) {
                assert!(known(&option), "{option} does not work: {row}");
                seen += 1;
            }
        }
        assert!(seen > 80, "only {seen} options found");
        let (table, _) = refused.split_once("Accepted and without effect").unwrap();
        for option in
            table.lines().filter(|line| line.starts_with("| `")).flat_map(|row| options(row.split(" | ").next().unwrap()))
        {
            assert!(!known(&option), "{option} is said not to be supported");
        }
    }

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
            assert!(
                HELP.contains(&long) || opt.short.is_some_and(|s| HELP.contains(&format!("-{s} "))),
                "{long} is not in --help"
            );
        }
        let all = [OPTIONS, DOWNLOAD_OPTIONS].concat();
        for opt in DOWNLOAD_OPTIONS {
            assert!(HELP.contains(&format!("--{}", opt.long.unwrap())));
        }
        let cmd = x_docs::command(
            "xs",
            "copy files like rsync, faster, over ssh",
            "xs [options] SRC... DEST\n       xs mirror [options] SRC/ DST/\n       xs backup [options] SRC... DST\n       xs mv [options] SRC... DST\n       xs import [options] SRC... DST\n       xs trash list|restore|empty DST\n       xs undo DST\n       xs diff [options] A B\n       xs get [options] HOST:PATH... FOLDER\n       xs pack [options] SRC... [HOST:]ARCHIVE\n       xs unpack [options] [HOST:]ARCHIVE FOLDER\n       xs place add|list|remove\n       xs help examples|OPTION\n       xs [download options] HTTP_URL... [DEST]\n       xs --download --input-file=LIST [DEST]\n       xs --write-devices IMAGE /dev/DISK\n       xs /dev/DISK BACKUP.img.zst\n       xs --server",
            &all,
            Some("SRC... DEST"),
        );
        x_docs::check_with(cmd, include_str!("../../xs-rs/man/xs.roff"), |shell, script| crate::complete::add_to(shell, &script));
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
        let cli = cli::parse(["-a", "--jobs=3", "src", "dst"].iter().map(OsString::from).collect()).unwrap();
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

    /// OPT-L3: a push waits for the destination's name, so it comes with the greeting, before the
    /// client has sent its configuration, unless that could change it.
    #[test]
    fn a_receiving_server_names_its_destination_at_once() {
        #[derive(Clone, Default)]
        struct Wire(Arc<std::sync::Mutex<Vec<u8>>>);
        impl Write for Wire {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let dest = tempfile::tempdir().unwrap();
        let kinds = |args: &[&str], role: u8| {
            let cli = cli::parse(args.iter().map(OsString::from).collect()).unwrap();
            let features = client_advertised(&cli.options, cli.verbose, role);
            let mut hello = Vec::new();
            let paths = [dest.path().as_os_str().to_owned()];
            xs_wire::write_frame(&mut hello, frame_type::HELLO, &client_hello(&cli, role, &paths, features)).unwrap();
            let wire = Wire::default();
            // The input ends after the greeting, so the server gives up while it reads the rest.
            let mut input = WireInput::new(&hello[..], 8 << 10, true);
            let _ =
                server(&mut input, BufWriter::new(wire.clone()), &Options::default(), Arc::new(IoControl::new()), false, None);
            let sent = wire.0.lock().unwrap().clone();
            let mut sent = &sent[..];
            let mut kinds = Vec::new();
            while let Ok(Some(frame)) = xs_wire::frame::read_frame_with_limit(&mut sent, 1 << 20) {
                kinds.push(frame.kind);
            }
            kinds
        };
        assert!(kinds(&["-a", "src", "h:dst"], b'R').starts_with(&[frame_type::HELLO, frame_type::DEST]));
        assert!(kinds(&["-a", "--delete", "-z", "src", "h:dst"], b'R').starts_with(&[frame_type::HELLO, frame_type::DEST]));
        assert!(!kinds(&["-a", "--link-dest=../old", "src", "h:dst"], b'R').contains(&frame_type::DEST));
        assert!(!kinds(&["-a", "h:src", "dst"], b'S').contains(&frame_type::DEST));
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
        for role in *b"RS" {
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

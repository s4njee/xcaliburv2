//! Protocol constants, with the values `src/common.h` and `src/remote.cpp` give them.

/// The frame magic at the start of each HELLO (`MAGIC` in remote.cpp, without its terminating NUL).
pub const MAGIC: &[u8; 6] = b"XSYNC\x01";
/// `PROTO_VERSION` and `PROTO_MIN_VERSION`: a server accepts a client from 3 to 4.
pub const PROTO_VERSION: u64 = 4;
pub const PROTO_MIN_VERSION: u64 = 3;
/// Version 3 has no feature word; it implies these (`LEGACY_V3_FEATURES`).
pub const LEGACY_V3_FEATURES: u64 = 15;
/// Bytes of a frame header: `u32` payload length (little-endian) and `u8` type.
pub const HEADER_LEN: usize = 5;
/// The largest payload a peer accepts (`1u << 30`).
pub const MAX_PAYLOAD: u32 = 1 << 30;

/// Frame types, numbered from 1 in the order of remote.cpp's enum.
pub mod frame_type {
    pub const HELLO: u8 = 1;
    pub const DIR: u8 = 2;
    pub const NEED: u8 = 3;
    pub const DATA: u8 = 4;
    pub const LIST_END: u8 = 5;
    pub const DATA_END: u8 = 6;
    pub const DONE: u8 = 7;
    pub const MSG: u8 = 8;
    pub const IDMAP: u8 = 9;
    pub const DEST: u8 = 10;
    pub const OUTPUT: u8 = 11;
    pub const OUTPUT_CONFIG: u8 = 12;
    pub const DELTA_REQUEST: u8 = 13;
    pub const DELTA_SIGNATURE: u8 = 14;
    pub const DELTA_RETRY_ACK: u8 = 15;
    pub const LIST_ENTRY: u8 = 16;
    pub const IO_CONFIG: u8 = 17;
    pub const KEEPALIVE: u8 = 18;
    pub const FILTER_CONFIG: u8 = 19;
    pub const DELETE_CONFIG: u8 = 20;
    pub const PRUNE_CONFIG: u8 = 21;
    pub const RELATIVE_CONFIG: u8 = 22;
    pub const FILES_CONFIG: u8 = 23;
    pub const FILES_DATA: u8 = 24;
    pub const FILES_END: u8 = 25;
    pub const XATTR_CONFIG: u8 = 26;
    pub const XATTR_START: u8 = 27;
    pub const XATTR_CHUNK: u8 = 28;
    pub const XATTR_END: u8 = 29;
    pub const ACL_CONFIG: u8 = 30;
    pub const CHOWN_CONFIG: u8 = 31;
    pub const SPARSE_CONFIG: u8 = 32;
    pub const LINKDEST_CONFIG: u8 = 33;
    pub const PROGRESS: u8 = 34;
    pub const STAGE: u8 = 35;
    pub const PHASE: u8 = 36;
    pub const COMPRESS_CONFIG: u8 = 37;
    pub const APP_EVENT: u8 = 38;
    pub const APP_CONTROL: u8 = 39;
    pub const APP_END: u8 = 40;
    /// xs-rs only (`feature::JOURNAL`): the receiver's journal mark, sent just before
    /// F_DEST. Empty when the destination has none.
    pub const JOURNAL: u8 = 64;
    /// xs-rs only (`feature::JOURNAL`): the mark the receiver stores once the run ends
    /// cleanly, sent by the sender before its first DIR.
    pub const JOURNAL_BEGIN: u8 = 65;
    /// xs-rs only (`feature::DIRECT_TCP`): the client asks for direct data connections
    /// (how many, and a port or 0), after the configuration frames.
    pub const DIRECT_REQUEST: u8 = 66;
    /// xs-rs only (`feature::DIRECT_TCP`): the server's answer, inside ssh: its address, the
    /// port it listens on (0 when it declines) and the transfer's 256-bit key.
    pub const DIRECT_OFFER: u8 = 67;
    /// xs-rs only (`feature::DIRECT_TCP`): the client's verdict, one byte: 1 when every
    /// connection proved the key, 0 when the data stays on ssh.
    pub const DIRECT_DONE: u8 = 68;
    /// xs-rs only (`feature::DIRECT_RELAY`): a copy between two hosts (F11). The client
    /// passes the sending server's DIRECT_OFFER to the receiving server, then the number of
    /// connections; the receiving server connects and answers with DIRECT_DONE.
    pub const DIRECT_CONNECT: u8 = 69;
    /// xs-rs only (`feature::TOTALS`): the receiving server's counts for `--stats`, just
    /// before its DONE, for a client that is neither end (F11): entries seen (regular,
    /// directories, links, specials), their bytes, files and bytes written, bytes matched.
    pub const TOTALS: u8 = 70;
    /// Completes HELLO for peers with `feature::DELTA_SEED`, before other configuration.
    pub const DELTA_SEED: u8 = 71;
    /// xs-rs only (`feature::REMOVE_SOURCE`): entries now in place at the destination, which
    /// the sender may remove: a var count, then a listing id and an index for each.
    pub const REMOVE: u8 = 72;
    /// xs-rs only (`feature::OPTIONS`), the last configuration frame: a var count, then for
    /// each option a tag byte (`option_tag`) and its value (a str). A server refuses a tag it
    /// does not know. (73 and 74 are taken by work not merged here yet.)
    pub const OPTIONS_CONFIG: u8 = 75;
}

/// Directory frame flags (`DF_*`).
pub mod dir_flag {
    pub const ATTRS: u8 = 1;
    pub const SINGLE: u8 = 2;
    pub const NODELETE: u8 = 4;
    pub const ZSTD: u8 = 8;
    pub const APP_SCAN_FAILED: u8 = 16;
}

/// Record kinds inside a DATA frame (`R_*`).
pub mod record {
    pub const WHOLE: u8 = 1;
    pub const CHUNK: u8 = 2;
    pub const FAIL: u8 = 4;
    pub const END: u8 = 8;
    pub const LITERAL: u8 = 16;
    pub const DELTA_END: u8 = 32;
    pub const COPY: u8 = 64;
}

/// `F_MSG` kinds: plain output, an error, or a fatal error after which the sender exits.
pub mod msg_kind {
    pub const OUT: u8 = 0;
    pub const ERROR: u8 = 1;
    pub const FATAL: u8 = 2;
}

/// Feature bits (`PF_*`). The negotiated set is what both sides advertise.
pub mod feature {
    pub const CORE: u64 = 1;
    pub const ZSTD: u64 = 1 << 1;
    pub const IDMAP: u64 = 1 << 2;
    pub const SAFE_LINKS: u64 = 1 << 3;
    pub const RESUME: u64 = 1 << 4;
    pub const OUTPUT: u64 = 1 << 5;
    pub const DIR_OUTPUT: u64 = 1 << 6;
    pub const HLINK: u64 = 1 << 7;
    pub const DELTA: u64 = 1 << 8;
    pub const LIST: u64 = 1 << 9;
    pub const IO_CONTROL: u64 = 1 << 10;
    pub const FILTERS: u64 = 1 << 11;
    pub const MERGE_FILTERS: u64 = 1 << 12;
    pub const CVS_FILTERS: u64 = 1 << 13;
    pub const DELETE_AFTER: u64 = 1 << 14;
    pub const PRUNE_EMPTY: u64 = 1 << 15;
    pub const RELATIVE: u64 = 1 << 16;
    pub const FILES_FROM: u64 = 1 << 17;
    pub const XATTRS: u64 = 1 << 18;
    pub const XATTR_STREAM: u64 = 1 << 19;
    pub const ACL_POSIX: u64 = 1 << 20;
    pub const ACL_DARWIN: u64 = 1 << 21;
    pub const ACL_UUID: u64 = 1 << 22;
    pub const ATIMES: u64 = 1 << 23;
    pub const CRTIMES: u64 = 1 << 24;
    pub const OPEN_NOATIME: u64 = 1 << 25;
    pub const EXECUTABILITY: u64 = 1 << 26;
    pub const FILEFLAGS: u64 = 1 << 27;
    pub const CHOWN: u64 = 1 << 28;
    pub const SPARSE: u64 = 1 << 29;
    pub const LINK_DEST: u64 = 1 << 30;
    pub const PROGRESS_ACK: u64 = 1 << 31;
    pub const STAGE_METRICS: u64 = 1 << 32;
    pub const PROGRESS_PHASE: u64 = 1 << 33;
    pub const COMPRESS_POLICY: u64 = 1 << 34;
    pub const DIR_CHILDREN: u64 = 1 << 35;
    pub const APP_EVENTS: u64 = 1 << 36;
    pub const APP_CONTROLS: u64 = 1 << 37;
    pub const APP_LEASE: u64 = 1 << 38;
    pub const APP_PARTIALS: u64 = 1 << 39;
    /// xs-rs only, outside the C++ range (which ignores unknown bits): a receiver that
    /// honours HELLO's `dry_run` option. xs-rs 0.1.0 ignored that option and wrote, so a
    /// pushing dry run requires this bit before anything is sent.
    pub const DRY_RUN: u64 = 1 << 40;
    /// xs-rs only: the receiver fsyncs each file before publishing it (`--fsync`).
    pub const FSYNC: u64 = 1 << 41;
    /// xs-rs only: the receiver reserves each file's space before writing it (`--preallocate`).
    pub const PREALLOCATE: u64 = 1 << 42;
    /// xs-rs only: the sender lists every file type, as rsync's does, and the receiver skips
    /// what its options leave out with rsync's `skipping non-regular file "NAME"`; the names
    /// skipped still keep `--delete` from their destinations. Without it the sender leaves
    /// them out itself, as the C++ one expects.
    pub const ALL_TYPES: u64 = 1 << 43;
    /// xs-rs only: the sender sends a device's contents as a regular file (`--copy-devices`).
    pub const COPY_DEVICES: u64 = 1 << 44;
    /// xs-rs only: the receiver writes a file into an existing device at its name rather
    /// than replacing the device (`--write-devices`).
    pub const WRITE_DEVICES: u64 = 1 << 45;
    /// xs-rs only: the receiver keeps a journal mark on the destination root and trades it
    /// with the sender (`--journal`), so the sender can list only what changed since then.
    pub const JOURNAL: u64 = 1 << 46;
    /// xs-rs only: the receiver keeps an index of the destination between runs and lists a
    /// directory from it while the directory is unchanged (`--dest-index`).
    pub const DEST_INDEX: u64 = 1 << 47;
    /// xs-rs only: DATA travels on extra one-way streams beside the control stream, one per
    /// sending worker, when the transport offers them (xs-helper over iroh). Never advertised
    /// over ssh; the C++ xs does not have it, so negotiation leaves it off against a C++ peer.
    /// (Bit 40 on the iroh branch, where it was written; moved here when DRY_RUN took 40.)
    pub const DATA_STREAMS: u64 = 1 << 48;
    /// xs-rs only: file data on direct TCP connections beside the ssh session, sealed with
    /// AES-256-GCM under a key agreed inside ssh (`--direct`, direct.rs). Offered by a client
    /// that asks for it and by a server that sshd started, so it knows where it was reached.
    pub const DIRECT_TCP: u64 = 1 << 49;
    /// xs-rs only: in a copy between two hosts (F11), the receiving server can connect to
    /// the sending server's direct offer itself (DIRECT_CONNECT), so the file data does not
    /// pass through the client.
    pub const DIRECT_RELAY: u64 = 1 << 50;
    /// xs-rs only: the receiving server sends its counts in a TOTALS frame before DONE, for a
    /// client copying between two hosts (F11), which sees neither end's files.
    pub const TOTALS: u64 = 1 << 51;
    /// xs-rs only: this end has AES instructions. A server keeps the client's bit only when
    /// it has them too, so the negotiated bit means both ends do; the client then puts
    /// AES-GCM ahead of ChaCha20 in ssh's cipher list on later runs to that host.
    pub const AES_HARDWARE: u64 = 1 << 52;
    /// xs-rs only: direct TCP uses transcript-bound, rotating keys per stream and direction.
    /// The endpoints use AES-256-GCM with AES_HARDWARE, or ChaCha20-Poly1305 otherwise.
    pub const DIRECT_KEYS_V2: u64 = 1 << 53;
    /// Delta block checks and DELTA_END use the session seed confirmed after HELLO.
    pub const DELTA_SEED: u64 = 1 << 54;
    /// xs-rs only: the sender sends a symlink to a directory as the directory (`-k`).
    pub const COPY_DIRLINKS: u64 = 1 << 55;
    /// xs-rs only: the sender sends what an unsafe symlink refers to (`--copy-unsafe-links`).
    pub const COPY_UNSAFE_LINKS: u64 = 1 << 56;
    /// xs-rs only: the receiver keeps a symlink to a directory where a directory is sent (`-K`).
    pub const KEEP_DIRLINKS: u64 = 1 << 57;
    /// xs-rs only: the client HELLO ends with the destination layout options, `-T`'s and
    /// `--partial-dir`'s paths and a flags var (1 `--delay-updates`, 2 `--append`,
    /// 4 `--append-verify`, 8 `--compare-dest`, 16 `--copy-dest`, 32 `-b`, which its
    /// directory and suffix follow).
    pub const LAYOUT: u64 = 1 << 58;
    /// xs-rs only: `--remove-source-files`. The receiver says in REMOVE frames which entries
    /// are in place, and the sender removes their sources.
    pub const REMOVE_SOURCE: u64 = 1 << 59;
    /// xs-rs only: the client asks for options that have no bit of their own, in
    /// OPTIONS_CONFIG. The word is full, so later options go there too. (Bits 60 to 62 are
    /// taken by work not merged here yet.)
    pub const OPTIONS: u64 = 1 << 63;
}

/// The options an OPTIONS_CONFIG frame carries.
pub mod option_tag {
    /// `--usermap` and `--groupmap` rules, for a receiving peer.
    pub const USERMAP: u8 = 1;
    pub const GROUPMAP: u8 = 2;
    /// `--super` (`1`) or `--no-super` (`0`), for a receiving peer.
    pub const SUPER: u8 = 3;
    /// `--fake-super`, for the peer of a local copy (a remote one gets it from `-M`).
    pub const FAKE_SUPER: u8 = 4;
    /// `-y`'s level, for a receiving peer.
    pub const FUZZY: u8 = 5;
    /// `-B`'s block size in bytes, for a receiving peer.
    pub const BLOCK_SIZE: u8 = 6;
    /// `--ignore-missing-args` (`1`) or `--delete-missing-args` (`2`).
    pub const MISSING_ARGS: u8 = 7;
    /// `--no-implied-dirs`: implied directories are marked in the listing.
    pub const NO_IMPLIED_DIRS: u8 = 8;
    /// With `--delete`: DATA_END's code may carry `SOFT_ERROR`. Nothing is lost without it.
    pub const SOFT_ERRORS: u8 = 11;
    /// `--from0` for the per-directory merge files the peer reads.
    pub const FROM0: u8 = 12;
    /// `--delete-delay`, for a receiving peer that would otherwise take it for `--delete`.
    pub const DELETE_DELAY: u8 = 13;
    /// Added to DATA_END's code when none of the sender's errors could have left a file that
    /// is there out of the listing, so that --delete may go on.
    pub const SOFT_ERROR: u64 = 0x100;
    /// `--iconv`: the peer's charset. Names travel in UTF-8.
    pub const ICONV: u8 = 9;
    /// `--info`'s levels, one byte each, in `Info`'s order.
    pub const INFO: u8 = 10;
}

/// The boolean options of HELLO, one byte each, in `WIRE_V3_BOOL_OPTS` order.
pub const BOOL_OPTIONS: [&str; 32] = [
    "recursive",
    "dirs",
    "links",
    "copy_links",
    "perms",
    "times",
    "group",
    "owner",
    "devices",
    "specials",
    "compress",
    "dry_run",
    "del",
    "delete_excluded",
    "force",
    "update",
    "checksum",
    "size_only",
    "ignore_times",
    "ignore_existing",
    "existing",
    "one_fs",
    "inplace",
    "omit_dir_times",
    "omit_link_times",
    "numeric_ids",
    "itemize",
    "partial",
    "clone",
    "direct_new",
    "ignore_errors",
    "safe_links",
];

/// The integer options of HELLO, each an `svar`, in `WIRE_V3_INT_OPTS` order.
pub const INT_OPTIONS: [&str; 7] = ["verbose", "compress_level", "max_size", "min_size", "modify_window", "jobs", "max_delete"];

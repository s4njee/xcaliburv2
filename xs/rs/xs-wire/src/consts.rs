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
    /// xs only (`feature::JOURNAL`): the receiver's journal mark, sent just before
    /// F_DEST. Empty when the destination has none.
    pub const JOURNAL: u8 = 64;
    /// xs only (`feature::JOURNAL`): the mark the receiver stores once the run ends
    /// cleanly, sent by the sender before its first DIR.
    pub const JOURNAL_BEGIN: u8 = 65;
    /// xs only (`feature::DIRECT_TCP`): the client asks for direct data connections
    /// (how many, and a port or 0), after the configuration frames.
    pub const DIRECT_REQUEST: u8 = 66;
    /// xs only (`feature::DIRECT_TCP`): the server's answer, inside ssh: its address, the
    /// port it listens on (0 when it declines) and the transfer's 256-bit key.
    pub const DIRECT_OFFER: u8 = 67;
    /// xs only (`feature::DIRECT_TCP`): the client's verdict, one byte: 1 when every
    /// connection proved the key, 0 when the data stays on ssh.
    pub const DIRECT_DONE: u8 = 68;
    /// xs only (`feature::DIRECT_RELAY`): a copy between two hosts (F11). The client
    /// passes the sending server's DIRECT_OFFER to the receiving server, then the number of
    /// connections; the receiving server connects and answers with DIRECT_DONE.
    pub const DIRECT_CONNECT: u8 = 69;
    /// xs only (`feature::TOTALS`): the receiving server's counts for `--stats`, just
    /// before its DONE, for a client that is neither end (F11): entries seen (regular,
    /// directories, links, specials), their bytes, files and bytes written, bytes matched.
    pub const TOTALS: u8 = 70;
    /// Completes HELLO for peers with `feature::DELTA_SEED`, before other configuration.
    pub const DELTA_SEED: u8 = 71;
    /// xs only (`feature::REMOVE_SOURCE`): entries now in place at the destination, which
    /// the sender may remove: a var count, then a listing id and an index for each.
    pub const REMOVE: u8 = 72;
    /// xs only (`feature::DELETE_GUARD`), after OUTPUT_CONFIG: a var, `--max-delete=N%`'s
    /// share of the destination in hundredths of a percent plus one (0 for none, so 1 to
    /// 10,001), then a flags byte: 1 refuses a destination unrelated to the source.
    pub const DELETE_GUARD_CONFIG: u8 = 73;
    /// xs only (`feature::EXTENDED`), right after DELTA_SEED: the client's word of
    /// `extended` bits, a var.
    pub const EXTENDED_CONFIG: u8 = 74;
    /// xs only (`extended::DEDUP`), from the sender: a file it would have made from an earlier
    /// one, then that one, each a listing id and an index.
    pub const TWIN_REQUEST: u8 = 75;
    /// xs only (`extended::DEDUP`): the receiver's answer, once the earlier file is done: the
    /// file asked about, and a byte, 1 when the earlier one is in place.
    pub const TWIN_REPLY: u8 = 76;
}

/// Directory frame flags (`DF_*`).
pub mod dir_flag {
    pub const ATTRS: u8 = 1;
    pub const SINGLE: u8 = 2;
    pub const NODELETE: u8 = 4;
    pub const ZSTD: u8 = 8;
    pub const APP_SCAN_FAILED: u8 = 16;
    /// xs only, with `feature::DIR_PARTS`: the listing goes on in another DIR frame, whose
    /// parent is this one.
    pub const MORE: u8 = 32;
    /// xs only, with `feature::DIR_PARTS`: this frame goes on with the listing of its
    /// parent frame's directory, rather than a subdirectory of it.
    pub const PART: u8 = 64;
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
    /// xs only, with `extended::LOCAL_COPY`: a source on the receiver's own machine, by path.
    pub const LOCAL: u8 = 128;
    /// xs only, with `extended::DEDUP`: the contents of the file that a TWIN_REPLY agreed to.
    pub const TWIN: u8 = 3;
}

/// `F_MSG` kinds: plain output, an error, or a fatal error after which the sender exits.
pub mod msg_kind {
    pub const OUT: u8 = 0;
    pub const ERROR: u8 = 1;
    pub const FATAL: u8 = 2;
    /// xs only, with `extended::ERROR_RECORDS`: one failure, with the side, the file and
    /// its errno (`ErrorRecord`), for the client's `error` event. Not printed by the server.
    pub const RECORD: u8 = 3;
    /// xs only, with `extended::FREE_SPACE`: the code is the bytes free where the receiver
    /// writes, the text, in decimal, how many more than now the copy so far would take.
    pub const SPACE: u8 = 4;
    /// xs only, with `extended::FIT_DISK`: the receiver's removable disk has everything.
    pub const SYNCED: u8 = 5;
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
    /// xs only, outside the C++ range (which ignores unknown bits): a receiver that
    /// honours HELLO's `dry_run` option. xs 0.1.0 ignored that option and wrote, so a
    /// pushing dry run requires this bit before anything is sent.
    pub const DRY_RUN: u64 = 1 << 40;
    /// xs only: the receiver fsyncs each file before publishing it (`--fsync`).
    pub const FSYNC: u64 = 1 << 41;
    /// xs only: the receiver reserves each file's space before writing it (`--preallocate`).
    pub const PREALLOCATE: u64 = 1 << 42;
    /// xs only: the sender lists every file type, as rsync's does, and the receiver skips
    /// what its options leave out with rsync's `skipping non-regular file "NAME"`; the names
    /// skipped still keep `--delete` from their destinations. Without it the sender leaves
    /// them out itself, as the C++ one expects.
    pub const ALL_TYPES: u64 = 1 << 43;
    /// xs only: the sender sends a device's contents as a regular file (`--copy-devices`).
    pub const COPY_DEVICES: u64 = 1 << 44;
    /// xs only: the receiver writes a file into an existing device at its name rather
    /// than replacing the device (`--write-devices`).
    pub const WRITE_DEVICES: u64 = 1 << 45;
    /// xs only: the receiver keeps a journal mark on the destination root and trades it
    /// with the sender (`--journal`), so the sender can list only what changed since then.
    pub const JOURNAL: u64 = 1 << 46;
    /// xs only: the receiver keeps an index of the destination between runs and lists a
    /// directory from it while the directory is unchanged (`--dest-index`).
    pub const DEST_INDEX: u64 = 1 << 47;
    /// xs only: DATA travels on extra one-way streams beside the control stream, one per
    /// sending worker, when the transport offers them (xs-helper over iroh). Never advertised
    /// over ssh; the C++ xs does not have it, so negotiation leaves it off against a C++ peer.
    /// (Bit 40 on the iroh branch, where it was written; moved here when DRY_RUN took 40.)
    pub const DATA_STREAMS: u64 = 1 << 48;
    /// xs only: file data on direct TCP connections beside the ssh session, sealed with
    /// AES-256-GCM under a key agreed inside ssh (`--direct`, direct.rs). Offered by a client
    /// that asks for it and by a server that sshd started, so it knows where it was reached.
    pub const DIRECT_TCP: u64 = 1 << 49;
    /// xs only: in a copy between two hosts (F11), the receiving server can connect to
    /// the sending server's direct offer itself (DIRECT_CONNECT), so the file data does not
    /// pass through the client.
    pub const DIRECT_RELAY: u64 = 1 << 50;
    /// xs only: the receiving server sends its counts in a TOTALS frame before DONE, for a
    /// client copying between two hosts (F11), which sees neither end's files.
    pub const TOTALS: u64 = 1 << 51;
    /// xs only: this end has AES instructions. A server keeps the client's bit only when
    /// it has them too, so the negotiated bit means both ends do; the client then puts
    /// AES-GCM ahead of ChaCha20 in ssh's cipher list on later runs to that host.
    pub const AES_HARDWARE: u64 = 1 << 52;
    /// xs only: direct TCP uses transcript-bound, rotating keys per stream and direction.
    /// The endpoints use AES-256-GCM with AES_HARDWARE, or ChaCha20-Poly1305 otherwise.
    pub const DIRECT_KEYS_V2: u64 = 1 << 53;
    /// Delta block checks and DELTA_END use the session seed confirmed after HELLO.
    pub const DELTA_SEED: u64 = 1 << 54;
    /// xs only: the sender sends a symlink to a directory as the directory (`-k`).
    pub const COPY_DIRLINKS: u64 = 1 << 55;
    /// xs only: the sender sends what an unsafe symlink refers to (`--copy-unsafe-links`).
    pub const COPY_UNSAFE_LINKS: u64 = 1 << 56;
    /// xs only: the receiver keeps a symlink to a directory where a directory is sent (`-K`).
    pub const KEEP_DIRLINKS: u64 = 1 << 57;
    /// xs only: the client HELLO ends with the destination layout options, `-T`'s and
    /// `--partial-dir`'s paths and a flags var (1 `--delay-updates`, 2 `--append`,
    /// 4 `--append-verify`, 8 `--compare-dest`, 16 `--copy-dest`, 32 `-b`, which its
    /// directory and suffix follow).
    pub const LAYOUT: u64 = 1 << 58;
    /// xs only: `--remove-source-files`. The receiver says in REMOVE frames which entries
    /// are in place, and the sender removes their sources.
    pub const REMOVE_SOURCE: u64 = 1 << 59;
    /// xs only: a directory with more entries than one part is listed in several DIR
    /// frames (`dir_flag::MORE`, `dir_flag::PART`), each with its own id, NEED and child
    /// count, so neither end holds the whole listing at once (OPT-M10).
    pub const DIR_PARTS: u64 = 1 << 60;
    /// xs only: `--delete`'s guards, in DELETE_GUARD_CONFIG. With `--max-delete=N%` the
    /// receiver removes nothing when `--delete` would remove more than that share of the
    /// destination (UX-U6); `xs mirror` also has it refuse, before writing, a non-empty
    /// destination whose top level shares no name with the source's (UX-U5).
    pub const DELETE_GUARD: u64 = 1 << 61;
    /// xs only: a second word of feature bits (`extended`), as this word has run out. The
    /// server's HELLO answer ends with its word (a var) and its `--version` line (a str); the
    /// client sends its word in EXTENDED_CONFIG. Each side uses the bits both words have.
    pub const EXTENDED: u64 = 1 << 62;
    /// xs only: `-c`, resume prefixes and DELTA_END use BLAKE3, not XXH3-128
    /// (`--checksum-choice=blake3`). A client offers it only when asked to.
    pub const BLAKE3: u64 = 1 << 63;
}

/// The second word of feature bits (`feature::EXTENDED`).
pub mod extended {
    /// The far end sends each failure, with the file it was about, as a RECORD message
    /// (XDO-02). Asked for by a `--progress=json` client.
    pub const ERROR_RECORDS: u64 = 1;
    /// A receiving far end puts each written file's XXH3-128 in its OUTPUT events
    /// (XDO-05.1). Asked for by a `--progress=json` client.
    pub const FILE_DIGESTS: u64 = 1 << 1;
    /// The receiver copies large files itself from the paths the sender names (OPT-B1). Only a
    /// local copy's own peer offers or accepts it.
    pub const LOCAL_COPY: u64 = 1 << 2;
    /// `--no-atomic`: a receiving far end writes a new file under its own name.
    pub const DIRECT_NEW: u64 = 1 << 3;
    /// `--memory`: the client's word is followed by the bytes the far end may use, a var
    /// (HW-H9.1).
    pub const MEMORY: u64 = 1 << 4;
    /// The receiver keeps the start of a large file whose copy stops, without being asked
    /// (UX-U30), so NEED offers resume prefixes as with `--partial`.
    pub const KEEP_LARGE: u64 = 1 << 5;
    /// A device's number is sent as its major times 2^32 plus its minor, not as the sending
    /// system's 32-bit `dev_t` (P2-5).
    pub const DEVICE_NUMBERS: u64 = 1 << 6;
    /// The receiver sends `msg_kind::SPACE` once it asks for more than its disk has free, and at
    /// the end of a dry run (UX-U23).
    pub const FREE_SPACE: u64 = 1 << 7;
    /// The receiver makes the destination's missing parents, and says which (UX-U3).
    pub const MAKE_PARENTS: u64 = 1 << 8;
    /// The receiver leaves out what a FAT or exFAT disk cannot keep, and says when a
    /// removable disk has everything (UX-U14, UX-U15).
    pub const FIT_DISK: u64 = 1 << 9;
    /// The filter rule `:g .gitignore`: each directory's file, read as git reads it (UX-U35).
    pub const GITIGNORE: u64 = 1 << 10;
    /// `--newer-than` and `--older-than` (UX-U38). The client's word is followed by the first
    /// mtime the receiver takes and the first after it that it does not, two svars.
    pub const AGE: u64 = 1 << 11;
    /// `--block-size` (P2-7). The client's word is followed by the size, a var, after `AGE`'s.
    pub const BLOCK_SIZE: u64 = 1 << 12;
    /// `--fuzzy` (P2-10): a push's receiver compares a new file with one of a similar name.
    pub const FUZZY: u64 = 1 << 13;
    /// `--usermap` and `--groupmap` (P2-1). The client's word is followed by both, as strings,
    /// after `BLOCK_SIZE`'s.
    pub const ID_MAPS: u64 = 1 << 14;
    /// `--super`: a push's receiver tries what only root may do, root or not.
    pub const SUPER: u64 = 1 << 15;
    /// `--trash`: the receiver moves what it replaces or deletes into the destination's trash
    /// folder. The client's word is followed by which run this is, a str (UX-U7).
    pub const TRASH: u64 = 1 << 16;
    /// The second pass of `xs mv`: the receiver writes no data, but compares and syncs what it
    /// has, and only then says which sources, folders included, may go (UX-U8). Followed by
    /// which run this is, as TRASH is.
    pub const VERIFY: u64 = 1 << 17;
    /// `--no-super`: a push's receiver does not use what only root may do.
    pub const NO_SUPER: u64 = 1 << 18;
    /// `--fake-super` for the other end (`-M--fake-super`), whichever way the copy goes.
    pub const FAKE_SUPER: u64 = 1 << 19;
    /// `--detect-renames` (UX-U9): a push's receiver compares a new file with one of the same
    /// size and time anywhere in the destination.
    pub const RENAMES: u64 = 1 << 20;
    /// `-A` between two Macs: the ACL records are a Mac's (`acls_darwin.rs`), not POSIX ones.
    pub const MAC_ACLS: u64 = 1 << 21;
    /// `--ignore-missing-args`: a sending far end leaves out a source that is not there.
    pub const IGNORE_MISSING: u64 = 1 << 22;
    /// `--delete-missing-args`: it is listed as an entry of no kind, whose name the receiver
    /// deletes.
    pub const DELETE_MISSING: u64 = 1 << 23;
    /// `--no-implied-dirs`: a directory that a path only passes through has 2 for its `rdev`,
    /// and keeps its own attributes at the receiver.
    pub const NO_IMPLIED_DIRS: u64 = 1 << 24;
    /// `--iconv`: names travel in UTF-8, and the far end's charset follows the word.
    pub const ICONV: u64 = 1 << 25;
    /// `--nice`: the server lowers its own priority.
    pub const BACKGROUND: u64 = 1 << 26;
    /// A `--bwlimit` that follows the time of day; the client's time and the rates follow the word.
    pub const RATE_SCHEDULE: u64 = 1 << 27;
    /// `--dedup`: of large files that are the same, one is sent and the receiver copies it.
    pub const DEDUP: u64 = 1 << 28;
    /// `--immutable`: a push's receiver holds a new file whose name is a BLAKE3 against it.
    pub const IMMUTABLE: u64 = 1 << 29;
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

# The xs wire protocol

What two copies of `xs` say to each other. It is for people who change the protocol or read a capture of it. The numbers are in [`consts.rs`](../rs/xs-wire/src/consts.rs), and a test (`xs-wire/tests/protocol_doc.rs`) fails when the tables here and that file disagree. The protocol is xs's own. With rsync at the other end, xs runs the real rsync instead.

[transports.md](transports.md) and [crypto.md](crypto.md) say what carries and protects these bytes: ssh, or `xs-helper` over iroh. The protocol itself neither authenticates nor encrypts, except for the data connections of `--direct`.

## Who talks to whom

The **client** is the program that was started. It starts `xs --server` at the other end, for a local copy too, and the two talk through the server's standard input and output. The client's HELLO carries the paths and options, so they are not on the server's command line.

The **sender** has the source and the **receiver** the destination. In a push the client sends, in a pull the server does. A copy between two hosts has a client that is neither, and passes frames between two servers.

## Frames

Everything is a frame: the payload's length (4 bytes, little-endian, at most 1 GiB), a type (1 byte), and the payload. Most types have a lower limit, which is checked before the payload is read: 8 MiB for control frames, 64 MiB for a listing and 8 MiB for file data, both also after decompression.

Inside a payload:

| Name here | On the wire |
|---|---|
| `byte` | One byte. As a flag it is 0 or 1 |
| `var` | An unsigned integer, seven bits a byte, lowest first (LEB128), at most ten bytes |
| `svar` | A signed integer: zigzag (0, -1, 1, -2 become 0, 1, 2, 3), then `var` |
| `str` | A `var` length, then that many bytes. Paths are bytes, not text |
| `sum64` | XXH3-64, 8 bytes little-endian |
| `sum128` | XXH3-128, its low half and then its high half, each 8 bytes little-endian. With BLAKE3, the 32 bytes of the BLAKE3 |

A receiver treats every value as untrusted. It refuses names that are empty, `.`, `..`, or hold a `/` or a NUL, data that it did not ask for, and bytes left over at the end of a payload.

A compressed body is a `var` with its size before compression, then one zstd frame. A body that would not get smaller is sent as it is.

## A run

1. The client sends **HELLO**, and the server answers with its own.
2. The client sends the configuration frames, one for each negotiated feature that has one, in the order given below.
3. With `--direct`, both agree on data connections (DIRECT_REQUEST, DIRECT_OFFER, DIRECT_DONE).
4. The receiver sends **JOURNAL** if that was negotiated, then **DEST**: which machine and folder it writes to. The sender uses it to avoid copying a destination into itself.
5. The sender walks the source and sends a **DIR** for each folder, a parent always before what is in it, and **LIST_END** after the last.
6. For each DIR the receiver compares the entries with what it has, and answers with one **NEED**: the files whose contents it wants.
7. The sender answers with those files in **DATA** frames. Files may be mixed and in any order. For a file that both ends have, the sender can first ask for the receiver's block checksums (DELTA_REQUEST, DELTA_SIGNATURE).
8. After the last file the sender sends **DATA_END** with its exit code.
9. The receiver finishes: folder times, hard links, deletions. It ends the run with **DONE**.

Steps 5 to 8 overlap: files travel while the source is still being listed. MSG, OUTPUT, PROGRESS and KEEPALIVE can come between other frames.

`--list-only` has no receiver. After the configuration the server sends a LIST_ENTRY for each entry, then LIST_END.

## HELLO

The client's: the six bytes `XSYNC\x01`, `var` version, `byte` role, `var` features, 32 option flags of a byte each, 7 options as `svar`, `var` count and the filter rules as `str`, `var` count and the paths as `str`. The role is the server's: `R` when it receives, `S` when it sends. With LAYOUT in the features the HELLO goes on with `-T`'s path, `--partial-dir`'s path, a `var` of flags, and, for `-b`, the backup folder and suffix.

The server's: the same six bytes, `var` version, `var` features. With EXTENDED it goes on with a `var`, the extended bits it has, and a `str`, its `--version` line.

**Version.** It is 4, and a server also accepts 3. A version 3 HELLO has no features, and stands for the first four. A server that refuses a version answers with a fatal MSG that names both.

**Features.** The client offers the bits it wants for this run. The server answers with those that it has too, and that set is what applies. Unknown bits are ignored, so a new feature takes a new bit and leaves the version alone. When an option cannot work without its bit, the client stops before anything is written, or warns and goes on without it.

The option flags, in order: <!-- flags -->`recursive`, `dirs`, `links`, `copy_links`, `perms`, `times`, `group`, `owner`, `devices`, `specials`, `compress`, `dry_run`, `del`, `delete_excluded`, `force`, `update`, `checksum`, `size_only`, `ignore_times`, `ignore_existing`, `existing`, `one_fs`, `inplace`, `omit_dir_times`, `omit_link_times`, `numeric_ids`, `itemize`, `partial`, `clone`, `direct_new`, `ignore_errors`, `safe_links`<!-- end -->.

The integer options, in order: <!-- ints -->`verbose`, `compress_level`, `max_size`, `min_size`, `modify_window`, `jobs`, `max_delete`<!-- end -->.

## Configuration frames

Each is sent if, and only if, its feature was negotiated, in this order:

| Frame | Feature | Payload |
|---|---|---|
| DELTA_SEED | DELTA_SEED | 8 bytes, little-endian and not zero: the seed of this run's block checksums |
| EXTENDED_CONFIG | EXTENDED | `var`, the client's extended bits, then the values of some of them (below) |
| IO_CONFIG | IO_CONTROL | `var` bytes a second (`--bwlimit`), `var` seconds (`--timeout`); 0 for none |
| COMPRESS_CONFIG | COMPRESS_POLICY | `byte`, whether the level was given; `str`, `--skip-compress` |
| XATTR_CONFIG | XATTRS | `byte`, 1 for `-X` or 2 for `-XX` |
| ACL_CONFIG | ACL_POSIX | `byte`, 1 |
| CHOWN_CONFIG | CHOWN | `str` user, `str` group |
| SPARSE_CONFIG | SPARSE | `byte`, 1 |
| LINKDEST_CONFIG | LINK_DEST | `var` count, then the folders as `str` |
| RELATIVE_CONFIG | RELATIVE | `byte`, 1 |
| FILES_CONFIG | FILES_FROM | `byte`, 1 when the client has the list and 2 when the server does; `byte`, `--from0`; `str`, the server's file |
| FILTER_CONFIG | FILTERS | with CVS_FILTERS a `byte` for `-C`; `var` count, then the rules as `str` |
| DELETE_CONFIG | DELETE_AFTER | `byte`, 1 |
| PRUNE_CONFIG | PRUNE_EMPTY | `byte`, 1 |
| OUTPUT_CONFIG | DIR_OUTPUT | four `byte`: show attributes, show what is unchanged, make parent folders, delete before |
| DELETE_GUARD_CONFIG | DELETE_GUARD | `var`, the share of `--max-delete=N%` in hundredths of a percent plus 1, or 0; `byte`, whether to refuse an unrelated destination |

The server answers FILES_CONFIG with a FILES_CONFIG of one byte, whether names end in NUL. The end that has the list then sends it in FILES_DATA frames of up to 64 KiB, and FILES_END with the number of bytes.

These extended bits have a value after the word, in this order: MEMORY (`var` bytes), AGE (two `svar` times), BLOCK_SIZE (`var`), ID_MAPS (two `str`), TRASH or VERIFY (one `str`), ICONV (`str`), RATE_SCHEDULE (`var`, the second of the client's day; `str`, the rates).

## Listings

**DIR:** `var` id, `var` the parent's id plus 1 (0 for the root), `var` its index in the parent's listing, `byte` flags. The rest is the body, compressed when the flag ZSTD is set:

- `str` path, relative to the root of the transfer
- the folder's attributes: `var` mode, `svar` mtime, `var` its nanoseconds, `var` uid, `var` gid; `svar` atime with ATIMES; `svar` creation time with CRTIMES
- with DIR_OUTPUT, `var` size and `str` source path
- its extended attributes and ACLs, when negotiated
- with DIR_CHILDREN, `var`, how many of its entries will have a DIR of their own
- `var` count, at most 262,144, and the entries

**An entry:** `str` name, `byte` kind, `var` mode, `svar` mtime, `var` nanoseconds; `var` uid with `-o` and `var` gid with `-g` (both with CHOWN); `svar` atime and creation time as above. Then, by kind:

| Kind | | What follows |
|---|---|---|
| 0 | a missing source, for `--delete-missing-args` | nothing |
| 1 | file | `var` size; with `-c`, `sum128` of its contents |
| 2 | folder | `var`, 1 for a mount point that `-x` stops at, 2 for one a path only passes through; with RELATIVE or FILES_FROM a `byte`, whether to go into it |
| 3 | symlink | `str` target |
| 4, 5 | FIFO, socket | nothing |
| 6, 7 | character and block device | `var` device number: with DEVICE_NUMBERS its major times 2^32 plus its minor |

Then, with HLINK, `var` device, `var` inode, `var` link count, `svar` and `var` ctime; with OUTPUT, `var` size unless it is a file, and `str` source path; with CVS_FILTERS, RELATIVE or FILES_FROM, `str` source path; extended attributes; ACLs.

**Extended attributes:** `byte`, 0 when they could not be read; `var` count; for each `str` name, a `byte`, and either `str` value (0) or `var` id (1) of a large value that XATTR_START, XATTR_CHUNK and XATTR_END brought before.

**ACLs:** `byte`, 0 when they could not be read; `var` flags; then two lists, access and default, of a `var` count and for each `var` tag, `var` permissions, `var` flags, `var` id, `str` name.

**NEED:** `var` id of the DIR; with PRUNE_EMPTY a `var`, how many folders were left out; `var` count; for each file a `var`, how far its index is past the one before. After each index, with RESUME, `var` the size of the part already there, followed unless that is 0 by the XXH3-128 of that part as two `var`, low half first (with BLAKE3, by its 32 bytes as four `var`, each 8 of them little-endian); with DELTA a `byte`, 1 when there is an older file to compare with.

## File data

**DATA:** `byte`, 1 when compressed; `sum64` of the records before compression; then the records. A receiver that finds another checksum ends the run. Each record begins with `var` DIR id, `var` index and `byte` kind:

| Kind | Record | What follows |
|---:|---|---|
| 1 | WHOLE | the file's attributes, `str` contents. For files up to 512 KiB |
| 2 | CHUNK | `var` attempt; with RESUME, `var` bytes kept from an earlier run; `var` offset; `var` file size; `str` contents |
| 3 | TWIN | `var` size, the attributes. The contents are those of the file that a TWIN_REPLY agreed to |
| 4 | FAIL | nothing: the file could not be read |
| 8 | END | `var` attempt; with RESUME, `var` bytes kept; `var` file size; `byte` status; the attributes |
| 16 | LITERAL | `var` attempt, `var` offset, `var` file size, `str` contents of up to 64 KiB |
| 32 | DELTA_END | as END without the bytes kept, then `sum128` of the whole file |
| 64 | COPY | `var` attempt, `var` offset, `var` file size, `var` first block, `var` number of blocks of the receiver's older file |
| 128 | LOCAL | `var` size, `str` absolute path, the attributes. Only between a local copy's own two ends |

The attributes are `var` mode, `var` uid, `var` gid, `svar` mtime, `var` nanoseconds, then atime, creation time and hard-link fields as in an entry, extended attributes and ACLs. A status is 0 when the file is complete, 1 when it changed while it was read and will be sent again with the next attempt number, and 2 when it ended early or could not be read to its end.

**Deltas.** DELTA_REQUEST has the `var` DIR id and `var` index. DELTA_SIGNATURE repeats them, then a `byte`, 1 when the rest is compressed: `byte`, 0 when there is nothing to compare with; `var` size of the older file; `var` block size (1 KiB to 256 KiB); `var` number of blocks; and for each block 4 bytes of rsync's rolling checksum and a `sum64`. The strong checksums take the run's seed, so nobody can prepare two blocks that look the same. A file made from a delta is checked against its `sum128` before it gets its name.

**Same files.** TWIN_REQUEST names a file and an earlier one, each a `var` DIR id and `var` index. TWIN_REPLY names the first again with a `byte`, 1 when the earlier one is in place and unchanged.

## The other frames

- **MSG:** `byte` kind, `var` exit code, then text to the end. The kinds are in a table below. A RECORD has in place of the text a `byte` side (0 sender, 1 receiver), a `byte` and `str` path if there is one, `var` errno plus 1, and the message.
- **OUTPUT**, one line of `-i`: `str` itemize code, `str` path, `str` source, `str` target, `byte` kind, `var` size, `var` bytes, `svar` time; with HLINK a `byte`, whether the target is a hard link; with FILE_DIGESTS a `byte` and 16 bytes, the XXH3-128 as `xxh128sum` prints it.
- **PROGRESS**, from the receiver: `var` bytes and `var` files written.
- **IDMAP**, before a listing that needs it: for each new id a `byte` (0 user, 1 group), `var` id and `str` name.
- **DEST:** `str` machine, `str` path, `var` device, `var` inode.
- **REMOVE:** `var` count, then a `var` DIR id and `var` index for each entry whose source may go.
- **LIST_ENTRY:** `str` path, `byte` kind, `var` mode, `var` size, `svar` mtime, `str` target, and the source path when filters or relative paths are negotiated. LIST_END then has the `var` exit code and `var` count; after DIR frames it is empty.
- **DATA_END:** `var` exit code. **DONE:** `var` exit code, then `var` files, folders and links made, a 0, and `var` entries deleted.
- **TOTALS:** eight `var`: files, folders, links and specials seen, bytes seen, files written, bytes written, bytes matched.
- **DIRECT_REQUEST:** `var` connections, `var` port or 0. **DIRECT_OFFER:** `str` address, `var` port (0 to decline), 32 bytes of key. **DIRECT_CONNECT:** 4 bytes, big-endian, how many connections, then an offer. **DIRECT_DONE:** `byte`, 1 when every connection is up, then possibly the reason why not. The offer holds a secret: it only ever travels inside ssh and is never logged.
- **KEEPALIVE** is empty. Either side sends it when idle, once IO_CONFIG was exchanged.

## Numbers

A number is never used again for something else. New ones go in `consts.rs` and here.

### Frame types

| Type | Frame | From | |
|---:|---|---|---|
| 1 | HELLO | both | Version, options, paths |
| 2 | DIR | sender | One folder's listing, or a part of it |
| 3 | NEED | receiver | Which files of a DIR to send |
| 4 | DATA | sender | File contents |
| 5 | LIST_END | sender | The listing is complete |
| 6 | DATA_END | sender | Every file asked for was sent |
| 7 | DONE | receiver | The run is over |
| 8 | MSG | both | A message, an error or a fatal error |
| 9 | IDMAP | sender | Names of users and groups |
| 10 | DEST | receiver | Which folder is the destination |
| 11 | OUTPUT | receiver | One itemized change |
| 12 | OUTPUT_CONFIG | client | Configuration |
| 13 | DELTA_REQUEST | sender | Asks for the checksums of an older file |
| 14 | DELTA_SIGNATURE | receiver | Those checksums |
| 15 | DELTA_RETRY_ACK | receiver | `var` DIR id and `var` index: a delta that ended with status 1 was dropped, and the next attempt may come |
| 16 | LIST_ENTRY | server | One entry for `--list-only` |
| 17 | IO_CONFIG | client | Configuration |
| 18 | KEEPALIVE | both | Nothing to say |
| 19 | FILTER_CONFIG | client | Configuration |
| 20 | DELETE_CONFIG | client | Configuration |
| 21 | PRUNE_CONFIG | client | Configuration |
| 22 | RELATIVE_CONFIG | client | Configuration |
| 23 | FILES_CONFIG | both | Configuration, and the server's answer |
| 24 | FILES_DATA | both | A piece of the `--files-from` list |
| 25 | FILES_END | both | Its end |
| 26 | XATTR_CONFIG | client | Configuration |
| 27 | XATTR_START | sender | `var` id and `var` size of a large attribute value |
| 28 | XATTR_CHUNK | sender | `var` id, `var` offset, `str` up to 64 KiB of it |
| 29 | XATTR_END | sender | `var` id and `sum64` of the value |
| 30 | ACL_CONFIG | client | Configuration |
| 31 | CHOWN_CONFIG | client | Configuration |
| 32 | SPARSE_CONFIG | client | Configuration |
| 33 | LINKDEST_CONFIG | client | Configuration |
| 34 | PROGRESS | receiver | What is written so far |
| 35 | STAGE | | The retired C++ engine's |
| 36 | PHASE | | The retired C++ engine's |
| 37 | COMPRESS_CONFIG | client | Configuration |
| 38 | APP_EVENT | | The retired C++ engine's |
| 39 | APP_CONTROL | | The retired C++ engine's |
| 40 | APP_END | | The retired C++ engine's |
| 64 | JOURNAL | receiver | The mark of the last `--journal` run, or nothing |
| 65 | JOURNAL_BEGIN | sender | The mark to keep once this run ends well |
| 66 | DIRECT_REQUEST | client | Asks for data connections |
| 67 | DIRECT_OFFER | server | Where to connect, and the key |
| 68 | DIRECT_DONE | client | Whether they are up; from the receiving server in a copy between two hosts |
| 69 | DIRECT_CONNECT | client | Another server's offer, in a copy between two hosts |
| 70 | TOTALS | receiver | Counts for `--stats`, in a copy between two hosts |
| 71 | DELTA_SEED | client | Configuration |
| 72 | REMOVE | receiver | Sources that may be removed |
| 73 | DELETE_GUARD_CONFIG | client | Configuration |
| 74 | EXTENDED_CONFIG | client | Configuration |
| 75 | TWIN_REQUEST | sender | Is the file this one equals in place? |
| 76 | TWIN_REPLY | receiver | The answer |

### Features

Bits 0 to 39 come from the C++ engine, and the later ones are the Rust engine's.

| Bit | Feature | What both ends can do |
|---:|---|---|
| 0 | CORE | The protocol itself |
| 1 | ZSTD | Compressed bodies |
| 2 | IDMAP | Names of users and groups |
| 3 | SAFE_LINKS | `--safe-links` |
| 4 | RESUME | Go on with a file that is there in part |
| 5 | OUTPUT | OUTPUT lines from the receiver |
| 6 | DIR_OUTPUT | Those of folders too, and OUTPUT_CONFIG |
| 7 | HLINK | `-H` |
| 8 | DELTA | Send only what changed in a file |
| 9 | LIST | `--list-only` |
| 10 | IO_CONTROL | `--bwlimit`, `--timeout` and keep-alives |
| 11 | FILTERS | Filter rules in FILTER_CONFIG |
| 12 | MERGE_FILTERS | Rule files in each folder |
| 13 | CVS_FILTERS | `-C` |
| 14 | DELETE_AFTER | The later timings of `--delete` |
| 15 | PRUNE_EMPTY | `-m` |
| 16 | RELATIVE | `-R` |
| 17 | FILES_FROM | `--files-from` |
| 18 | XATTRS | `-X` |
| 19 | XATTR_STREAM | Large values in frames of their own. Required by XATTRS |
| 20 | ACL_POSIX | `-A` |
| 21 | ACL_DARWIN | The C++ engine's ACLs between Macs. Now the extended bit MAC_ACLS |
| 22 | ACL_UUID | With ACL_DARWIN |
| 23 | ATIMES | `-U` |
| 24 | CRTIMES | `-N` |
| 25 | OPEN_NOATIME | `--open-noatime` |
| 26 | EXECUTABILITY | `-E` |
| 27 | FILEFLAGS | Reserved for `--fileflags`, which the Rust engine does not have |
| 28 | CHOWN | `--chown` |
| 29 | SPARSE | `-S` |
| 30 | LINK_DEST | `--link-dest` |
| 31 | PROGRESS_ACK | PROGRESS frames |
| 32 | STAGE_METRICS | The C++ engine's timings |
| 33 | PROGRESS_PHASE | The C++ engine's phases |
| 34 | COMPRESS_POLICY | `--skip-compress` and a level that was given |
| 35 | DIR_CHILDREN | How many folders are still to come under each DIR |
| 36 | APP_EVENTS | The C++ engine's file manager contract |
| 37 | APP_CONTROLS | The same |
| 38 | APP_LEASE | The same |
| 39 | APP_PARTIALS | The same |
| 40 | DRY_RUN | A receiver that writes nothing with `-n`. A push with `-n` requires it |
| 41 | FSYNC | `--fsync` |
| 42 | PREALLOCATE | `--preallocate` |
| 43 | ALL_TYPES | Every type is listed, and the receiver skips what the options leave out |
| 44 | COPY_DEVICES | `--copy-devices` |
| 45 | WRITE_DEVICES | `--write-devices` |
| 46 | JOURNAL | `--journal` |
| 47 | DEST_INDEX | `--dest-index` |
| 48 | DATA_STREAMS | DATA on extra streams of the transport. Never over ssh |
| 49 | DIRECT_TCP | `--direct` |
| 50 | DIRECT_RELAY | The same between two servers |
| 51 | TOTALS | The TOTALS frame |
| 52 | AES_HARDWARE | Both ends have AES instructions |
| 53 | DIRECT_KEYS_V2 | Keys for each connection and direction with `--direct` |
| 54 | DELTA_SEED | Seeded block checksums |
| 55 | COPY_DIRLINKS | `-k` |
| 56 | COPY_UNSAFE_LINKS | `--copy-unsafe-links` |
| 57 | KEEP_DIRLINKS | `-K` |
| 58 | LAYOUT | `-T`, `--partial-dir`, `-b`, `--append` and others, at the end of the HELLO |
| 59 | REMOVE_SOURCE | `--remove-source-files` |
| 60 | DIR_PARTS | A large folder is listed in several DIR frames |
| 61 | DELETE_GUARD | `--max-delete=N%`, and the check of `xs mirror` |
| 62 | EXTENDED | The bits of the next table |
| 63 | BLAKE3 | `--checksum-choice=blake3`: `sum128` and the digest in NEED are BLAKE3. The last free bit |

### Extended features

The server's are in its HELLO and the client's in EXTENDED_CONFIG. What both have applies.

| Bit | Feature | What both ends can do |
|---:|---|---|
| 0 | ERROR_RECORDS | Failures with their file, for `--progress=json` |
| 1 | FILE_DIGESTS | Each written file's XXH3-128, for `--progress=json` |
| 2 | LOCAL_COPY | The receiver copies large files itself, in a local copy |
| 3 | DIRECT_NEW | `--no-atomic` |
| 4 | MEMORY | `--memory` |
| 5 | KEEP_LARGE | The start of a large file is kept when its copy stops |
| 6 | DEVICE_NUMBERS | Device numbers that mean the same on every system |
| 7 | FREE_SPACE | The receiver says when its disk is too small |
| 8 | MAKE_PARENTS | It makes the destination's missing parents, and says which |
| 9 | FIT_DISK | It leaves out what a FAT or exFAT disk cannot keep |
| 10 | GITIGNORE | Rules read as git reads `.gitignore` |
| 11 | AGE | `--newer-than` and `--older-than` |
| 12 | BLOCK_SIZE | `--block-size` |
| 13 | FUZZY | `--fuzzy` |
| 14 | ID_MAPS | `--usermap` and `--groupmap` |
| 15 | SUPER | `--super` |
| 16 | TRASH | `--trash` |
| 17 | VERIFY | The second pass of `xs mv`, which compares before the source goes |
| 18 | NO_SUPER | `--no-super` |
| 19 | FAKE_SUPER | `--fake-super` at the other end |
| 20 | RENAMES | `--detect-renames` |
| 21 | MAC_ACLS | `-A` between two Macs |
| 22 | IGNORE_MISSING | `--ignore-missing-args` |
| 23 | DELETE_MISSING | `--delete-missing-args` |
| 24 | NO_IMPLIED_DIRS | `--no-implied-dirs` |
| 25 | ICONV | `--iconv` |
| 26 | BACKGROUND | `--nice` |
| 27 | RATE_SCHEDULE | A `--bwlimit` that follows the time of day |
| 28 | DEDUP | `--dedup` |
| 29 | IMMUTABLE | `--immutable`: the receiver of a push holds a new file whose name is a BLAKE3 against it |

### DIR flags

| Value | Flag | |
|---:|---|---|
| 1 | ATTRS | The root's own attributes are to be set |
| 2 | SINGLE | The source is one file, listed in a folder that is not part of the copy |
| 4 | NODELETE | The folder could not be read in full, so nothing is deleted there |
| 8 | ZSTD | The body is compressed |
| 16 | APP_SCAN_FAILED | The retired C++ engine's |
| 32 | MORE | The listing goes on in another DIR, whose parent is this one |
| 64 | PART | This DIR goes on with its parent's listing |

### MSG kinds

| Value | Kind | |
|---:|---|---|
| 0 | OUT | Text for standard output |
| 1 | ERROR | An error; the run goes on |
| 2 | FATAL | An error that ends the run |
| 3 | RECORD | One failure, with its file, for a program |
| 4 | SPACE | The disk is too small: the code is the bytes free, the text how many are missing |
| 5 | SYNCED | A removable disk has everything |

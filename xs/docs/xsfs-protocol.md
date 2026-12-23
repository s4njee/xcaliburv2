# xsfs protocol, draft 1

The wire protocol between `xsfs.ko` and the xsfs server, for gate 1 of
[the plan](../xs-kernel.md#implementation-order-and-acceptance-gates). It covers a read-only
session: one connection, one export, lookups, attributes, directory pages, reads and `statfs`.
Writes, reconnects and locks come in later drafts.

The codecs are [`kernel/proto.h`](../kernel/proto.h), which also builds in userspace, and
[`rs/xsfs/src/proto.rs`](../rs/xsfs/src/proto.rs). Both check themselves against the sample
frames in [`tests/xsfs/golden/`](../tests/xsfs/golden/).

## Transport and authentication

- TCP, port 7470 by default, always inside TLS 1.3. There is no plaintext mode.
- **The client** is the kernel, and it cannot run TLS itself:
  1. `xsfs.ko` connects the socket.
  2. It hands the socket to a handshake agent through the kernel's
     [handshake upcall](https://docs.kernel.org/networking/tls-handshake.html). The agent is
     `tlshd` from ktls-utils, or `xsfs-tlshd`.
  3. The agent runs the handshake, checks the server's certificate against the name the mount
     asked for, installs the session keys with kTLS, and gives the socket back.
  4. From then on the module reads and writes plain frames, and the kernel encrypts them.
- **Both ends authenticate.** The server presents a certificate for its name. The client
  presents one from the agent's configuration, and the server accepts only certificates issued
  by its client CA.
- **The server sends no session tickets.** The client's kTLS receive path takes only
  application data, so no post-handshake handshake records may arrive. A `close_notify` alert
  ends the session.

## Frames

Every integer is little-endian. Every frame, request or reply, starts with a 24-byte header:

| Offset | Size | Field | Meaning |
| --- | --- | --- | --- |
| 0 | 4 | `length` | bytes in the whole frame, header included; at least 24 |
| 4 | 2 | `opcode` | the operation; a reply repeats its request's |
| 6 | 2 | `flags` | bit 0 `REPLY`; the rest are 0 |
| 8 | 8 | `id` | chosen by the client, unique among its requests in flight, never 0 |
| 16 | 4 | `status` | in a reply, an error from the table below; in a request, 0 |
| 20 | 4 | reserved | 0 |

**Length limits and errors**
- A receiver drops the connection on a frame longer than its `max_frame` (4,096 until HELLO
  settles it), or shorter than the header.
- It does the same on a body that ends before a field it needs.
- A reply whose status is not `OK` has an empty body.

**Order and matching**
- Replies may come in any order; the client matches them by `id`.
- A client that has given up on a request (its caller was killed or timed out) forgets the
  `id` and drops the reply when it comes.

### Strings, handles and attributes

**String:** `u16` length, then that many bytes. No terminator; any byte but `/` and NUL.
Names are 1 to 255 bytes and are never `.` or `..`.

**Handle:** 16 opaque bytes that name one object of the export. The client only stores and
compares them. A handle the server no longer knows gets `STALE`.
- **This server's layout.** It writes an object number (`u64`) and the epoch of its run
  (`u64`), so a handle from an earlier run is stale.
- **Pinning.** It pins each object it hands out for the life of the run.
- **Later drafts** make handles persistent (the plan's `open_by_handle_at` work).

**Attributes:** 104 bytes.

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | `mode`: type and permission bits, with POSIX values (`S_IFDIR` 0o040000 ...) |
| 4 | 4 | `nlink` |
| 8 | 4 | `uid` |
| 12 | 4 | `gid` |
| 16 | 4 | `rdev_major` |
| 20 | 4 | `rdev_minor` |
| 24 | 8 | `size`: logical size in bytes |
| 32 | 8 | `blocks`: allocated space in 512-byte units |
| 40 | 8 | `ino`: stable within the export; hard links share it |
| 48 | 8 | `change`: changes whenever data or attributes change |
| 56 | 8 | `atime_sec` (signed) |
| 64 | 4 | `atime_nsec` |
| 68 | 4 | `blksize`: preferred I/O size |
| 72 | 8 | `mtime_sec` (signed) |
| 80 | 4 | `mtime_nsec` |
| 84 | 4 | reserved |
| 88 | 8 | `ctime_sec` (signed) |
| 96 | 4 | `ctime_nsec` |
| 100 | 4 | reserved |

## Operations

| Op | Name | Request body | Reply body |
| --- | --- | --- | --- |
| 1 | `HELLO` | `u32` magic `0x31465358` ("XSF1"), `u16` min version, `u16` max version, `u32` max frame, `u32` max I/O, `u16` credits, `u16` reserved, `u64` capabilities | `u16` version, `u16` credits, `u32` max frame, `u32` max I/O, `u32` reserved, `u64` capabilities, `u64` server epoch |
| 2 | `MOUNT` | string: export name | 16-byte export UUID, handle, attributes of the root |
| 3 | `GETATTR` | handle | attributes |
| 4 | `LOOKUP` | handle of a directory, string: name | handle, attributes |
| 5 | `READDIR` | handle, `u64` cookie, `u64` verifier, `u32` max bytes, `u32` reserved | `u64` verifier, `u32` count, `u8` eof, 3 reserved, then entries |
| 6 | `READ` | handle, `u64` offset, `u32` count, `u32` reserved | `u32` count, `u8` eof, 3 reserved, then the data |
| 7 | `STATFS` | handle | `u64` blocks, `u64` free blocks, `u64` available blocks, `u64` files, `u64` free files, `u32` block size, `u32` longest name |

### HELLO

- **First request.** HELLO must be the first request on a connection. Anything else first, or
  a wrong magic, gets `PROTO` and the connection closes.
- **Version.** The server picks the highest version both ends support, or answers `PROTO`.
  This draft is version 1.
- **The settled limits are each side's smaller value:**
  - `max frame`: at least 4,096;
  - `max I/O`: the largest READ count;
  - `credits`: requests a client may have in flight.
- **Capabilities** are bits both ends set. None are defined yet.

### MOUNT

The name is the part of `host:/export` after the slash, `media` for `nas:/media`. An unknown
export, or one the client's certificate may not use, gets `NOENT` or `ACCES`.

### READDIR

**The first call.** Cookie 0 and verifier 0 start the listing.

**Each entry:**

| Size | Field |
| --- | --- |
| 8 | `next`: the cookie that resumes after this entry |
| 8 | `ino` |
| 1 | `type`: 0 unknown, 1 regular, 2 directory, 3 symlink, 4 character device, 5 block device, 6 FIFO, 7 socket |
| 1 | reserved |
| 2 + n | string: the name |

**Paging.**
- A page holds whole entries and stays within `max bytes`.
- `eof` says no entries follow.
- The listing never includes `.` or `..`.

**Resuming.**
- To resume, send the last `next` and the reply's verifier.
- If the directory changed since that verifier, the server answers `BADCOOKIE`. A client may
  only list again from cookie 0. The gate-1 module reports `EIO` instead, since a listing
  started again can show an entry twice.

### READ

- `count` is at most the settled `max I/O`.
- A short reply is not an error.
- `eof` says the read reached the end of the file.

### Errors

The protocol's own numbers. Each side maps them to and from its native errors by this table,
never by passing errno values through.

| Code | Name | Linux errno |
| --- | --- | --- |
| 0 | `OK` | — |
| 1 | `PERM` | `EPERM` |
| 2 | `NOENT` | `ENOENT` |
| 5 | `IO` | `EIO` |
| 13 | `ACCES` | `EACCES` |
| 17 | `EXIST` | `EEXIST` |
| 18 | `XDEV` | `EXDEV` |
| 20 | `NOTDIR` | `ENOTDIR` |
| 21 | `ISDIR` | `EISDIR` |
| 22 | `INVAL` | `EINVAL` |
| 27 | `FBIG` | `EFBIG` |
| 28 | `NOSPC` | `ENOSPC` |
| 30 | `ROFS` | `EROFS` |
| 36 | `NAMETOOLONG` | `ENAMETOOLONG` |
| 39 | `NOTEMPTY` | `ENOTEMPTY` |
| 70 | `STALE` | `ESTALE` |
| 10001 | `BADCOOKIE` | the client restarts the listing |
| 10002 | `BADHANDLE` | `EBADF` |
| 10003 | `PROTO` | `EPROTO`; the connection closes |
| 10004 | `NOTSUPP` | `EOPNOTSUPP` |
| 10005 | `SERVERFAULT` | `EIO` |

An unknown code is `EIO`.

## Export boundary (this server)

- **Lookups.** The server resolves every lookup as one name under an open directory, with
  `O_NOFOLLOW`. A name never holds a `/`, so no lookup leaves the export.
- **Symlinks** are objects of their own. Their targets are for the client to follow; READLINK
  comes in gate 2.
- **Other filesystems.** A lookup that would cross onto another filesystem gets `XDEV`.

## Golden frames

`tests/xsfs/golden/NAME.hex` holds one frame as hex bytes, with whitespace and `#` comments
ignored. Each codec has a test that:
- builds the frame from the values its comment names, and compares the bytes;
- decodes the file and compares the values.

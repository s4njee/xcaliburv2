# Plan for a native xsync network filesystem

Implement `xsfs` as a Linux kernel filesystem backed by a custom xsync protocol. An `xs-rs`
server exports a live directory, and a client mounts it with `mount -t xsfs`. Programs use
ordinary system calls, so `ls`, `find`, `du`, `df`, editors, and build tools can work against the
mount. The client kernel module speaks directly to the Rust server over the network. The mount
requires neither FUSE nor `nfsd`.

```text
ls / du / editor → Linux VFS → xsfs.ko ⇄ xsfs protocol over TLS/TCP ⇄ xs-rs --serve-fs → ext4
```

Start with Linux clients and a Linux server backed by ext4. A read-only preview proves native
mounts and accurate metadata. A writable release adds ordinary multi-client filesystem semantics
and recovery. The server remains in userspace so export policy, authorization, and backing-store
changes can ship independently of the client kernel module.

## Where this fits in xsync

[`xs-engine`](rs/xs-engine/src/lib.rs) runs the current `--server` transfer peer over stdin and
stdout. Its DIR/NEED/DATA exchange and [`Transfer`](rs/xs-engine/src/api.rs) API are scoped to
copy jobs. A live mount needs persistent object and open handles, offset I/O, and multiple
independent requests in flight. Give it a dedicated listener, handshake, and protocol version.
Keep C++ and Rust transfer interoperability on the current [`xs-wire`](rs/README.md#source-and-development)
protocol. The [`--serve-fs` backlog](backlog.md) has related request/response work to
inspect before choosing what to port from `mount/serve-fs`.

| Planned location | Responsibility |
| --- | --- |
| `xs/kernel/` | C kernel module, Kbuild, mount lifecycle, VFS operations, session transport, and page cache integration. |
| `xs/rs/xs-engine/src/serve_fs/` | `--serve-fs` mode, named exports, credentials, request dispatch, and a Linux filesystem backend. Review [`receiver_sandbox.rs`](rs/xs-engine/src/receiver_sandbox.rs) and [`source_guard.rs`](rs/xs-engine/src/source_guard.rs) for reusable confinement primitives. |
| `xs/docs/xsfs-protocol.md` | Wire specification, error and retry rules, capability bits, and golden frames shared by the C and Rust codecs. |
| `xs/tests/xsfs/` | Userspace protocol client and a VM rig with a server and two kernel clients. |

## Mount and filesystem contract

Use the Linux filesystem context API to register `xsfs`, parse `host:/export`, establish the
session, and create the superblock from the root handle. Keep mount state scoped to the connection
and identity. Bound connect and shutdown waits, cancel pending RPCs during teardown, and release
workers, credentials, pages, and sockets after the last reference. Prototype against one supported
LTS kernel before committing to a distribution support matrix. [VFS documentation](https://docs.kernel.org/filesystems/vfs.html) · [Filesystem mount API](https://docs.kernel.org/filesystems/mount_api.html)

| Surface | Required behavior |
| --- | --- |
| `ls -la`, `stat`, `find` | Paginated `READDIR` with resumable cookies and optional attributes in each entry. `LOOKUP` and `GETATTR` return type, mode, mapped owner/group, link count, timestamps, logical size, stable inode number, and change version. Preserve byte names and symlink targets. |
| `du`, `du --apparent-size` | Report backing `st_blocks` in 512-byte units separately from `st_size`. Hard-link aliases share the same client inode number within the export so `du` counts them once by default. Verify sparse files against the server's `stat` and `du`. |
| `df` | Implement `STATFS` using backing filesystem block and inode counters. Define quota-adjusted reporting when an export has a quota. |
| `cat`, `cp`, random I/O | Open handles and bounded offset reads and writes. Preserve short I/O, EOF, sparse holes, and large offsets. Return checked errors such as `ENOSPC`, `EDQUOT`, and `EROFS`. |
| File and directory changes | Implement atomic create including `O_EXCL`, server-side `O_APPEND`, truncate, `mkdir`, `rmdir`, unlink, symlink, hard link, and atomic same-export rename and replacement. Open descriptors keep access to the old object across rename and last unlink while the server session retains it. Cross-export moves return `EXDEV`. |
| Metadata and coordination | Support `chmod`, permitted `chown`, timestamp updates, user xattrs, POSIX ACLs, file and directory `fsync`, and server-coordinated `fcntl` byte-range locks and `flock`. Advertise sparse seek and hole punching, `renameat2` flags, and shared writable `mmap` as capabilities once their semantics pass the two-client tests. |

## Protocol and consistency

- **Framing and negotiation.** Define a fixed-endian, length-delimited header with version, opcode,
  flags, and request ID. `HELLO` negotiates version, capabilities, maximum frame and I/O sizes, and
  in-flight credits. Match responses by request ID, cap directory pages and aggregate outstanding
  bytes, and validate lengths and integer ranges before allocating or copying. Specify protocol
  errors and map them to Linux errno independently of the server's native errno numbering.
- **Object and open identity.** Scope opaque object handles to an export UUID and object generation.
  A linked object keeps its identity across rename, hard links, reconnect, and an ordinary restart
  on the same backing filesystem. Pin live objects in the prototype. For persistent handles, test
  ext4's native handles first, using a narrowly privileged resolver scoped to an isolated export
  filesystem and rechecking client authorization before granting access. Treat a deleted or
  replaced object as stale and never resolve it to a recycled inode. Give open files separate
  session-scoped handles backed by open file descriptors. [Linux filesystem handle API](https://man7.org/linux/man-pages/man2/open_by_handle_at.2.html)
- **Cache and visibility.** Start with synchronous RPC writes and revalidate attributes, dentries,
  and data on open and after reconnect. Give in-mount mutations immediate visibility and define
  close-to-open visibility between clients. Include directory versions with page cookies, detect
  invalid cookies, and restart traversal explicitly. Use an exclusive managed tree for the first
  writable release so the server can track changes. Introduce invalidations and server-backed
  leases before enabling writeback or shared writable mappings. Evaluate the kernel netfs helpers
  for read folios, readahead, and later writeback. [Linux netfs library](https://docs.kernel.org/filesystems/netfs_library.html)
- **Durability and retries.** Successful writes reach the backing filesystem, and `FSYNC` waits
  for preceding writes and runs backing file or directory `fsync` before acknowledging durability.
  Make append position selection atomic at the server and return a short write when a single append
  exceeds the negotiated bound. Resume sessions across transient disconnects, retry reads when
  identity still matches, and deduplicate mutations by session and operation ID within the current
  server epoch. Retain replies until acknowledged within a bounded window. After an epoch change,
  report an unknown mutation outcome as an I/O error instead of replaying it. Reopen linked files
  only after verifying identity and permissions. Surface lost unlinked opens and locks explicitly,
  and fence old sessions before granting conflicting locks.

## Credentials and export boundaries

- Require authenticated TLS for deployment. In the feasibility spike, prove that the selected
  kernel can use the kTLS handshake upcall with a userspace handshake agent and that the client
  verifies the expected server name. The kernel module owns filesystem RPCs after the handshake.
  Keep client keys in the kernel keyring and authorize named exports by authenticated principal.
  [Kernel TLS handshake API](https://docs.kernel.org/networking/tls-handshake.html)
- Start with a private single-principal mount. For shared mounts, bind an authenticated user
  credential to each open or request and map it to server UID, GID, and supplemental groups. Enforce
  export, mode, and ACL policy server-side, including for cached handles. Treat client UID 0 as
  unprivileged unless explicitly mapped by policy. Scope credential and authorization caches to the
  principal and invalidate them when a session or export is revoked.
- Exports are named, confined to a configured root, and read-only by default. Resolve relative
  to rooted directory descriptors, validate each component, prevent traversal across mounts, and
  resolve child names under the authorized principal. Return symlink targets to the client for
  normal VFS traversal. Use an isolated backing filesystem for the first writable export so hard
  links and rename can be handled by the backing kernel within a single boundary. Stage transfer
  jobs outside the live tree, or have them write through the mounted filesystem once qualified.
  [Linux rooted path resolution](https://man7.org/linux/man-pages/man2/openat2.2.html)

## Implementation order and acceptance gates

1. **Feasibility spike.** Build and load `xsfs.ko` in a disposable Linux VM. Register the mount
   type, connect to a tiny Rust listener, negotiate a session, and expose one directory and regular
   file. Prove the authenticated transport, then test cancellation on unmount and server loss.
   Publish the first protocol draft and use shared golden frames for both codecs.
2. **Read-only preview.** Add named exports, paginated directories, inode identity, symlinks,
   `statfs`, and offset reads. Run `ls -la`, `find`, `stat`, `du`, `du --apparent-size`, `df`, and
   `cmp` through a real mount. Compare a sparse file, a hard-link pair, deep paths, byte names, and
   a directory with 100,000 entries against the backing tree. Exercise concurrent enumeration,
   stalled RPCs, and malformed-frame handling. Record cold and warm walk time and peak memory.
3. **Writable beta.** Add mutations, verified open handles, durability, and recovery before enabling
   `rw` on an export. Verify atomic editor saves, simultaneous append and exclusive create,
   rename with open descriptors, last unlink, sparse truncation, and full disks with two clients.
   Drop the reply after a mutation and check that reconnect applies it once. Kill the server before
   and after `fsync` acknowledgement and check the declared durability and stale-handle behavior.
4. **General-purpose release.** Finish shared identity, permission and ACL parity, xattrs,
   distributed locks, sparse allocation, and coherent mappings. Run the applicable `fstests`
   cases, kernel lockdep and memory-safety instrumentation, codec fuzz tests, and native tests
   on x86-64 and arm64. Benchmark sequential I/O and cold and warm `ls`/`du` against a stock NFS
   baseline before selecting RPC sizes, readahead, and cache defaults. Package a signed module for
   the kernels tested in CI and document install, mount options, upgrades, and unmount recovery.
   [Kernel filesystem test guidance](https://docs.kernel.org/filesystems/adding-new-filesystems.html) · [Module signing](https://docs.kernel.org/admin-guide/module-signing.html)

### Planned operator workflow

With the client module, credentials, and mount point installed, and `media` configured as a
read-only named export on `nas.example.net`:

```sh
# Server
xs-rs --serve-fs --config /etc/xs/fs.toml

# Client
sudo mount -t xsfs -o ro,nosuid,nodev nas.example.net:/media /mnt/xs
findmnt -n -o FSTYPE --mountpoint /mnt/xs
ls -la /mnt/xs
du -s -B1 /mnt/xs
du -s -B1 --apparent-size /mnt/xs
df -h /mnt/xs
sudo umount /mnt/xs
```

The mount test must report `xsfs` as the filesystem type and run with FUSE and the kernel NFS
client and server disabled in the test kernels.

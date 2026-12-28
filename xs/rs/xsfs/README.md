<div align="center">

# xsfs

**A native Linux network filesystem over TLS 1.3.**<br>
A kernel client, a small Rust server and a documented protocol. No FUSE, no NFS, no plaintext mode.

[![Version](https://img.shields.io/badge/version-0.1.0-DC143C?style=flat-square)](Cargo.toml)
[![Status](https://img.shields.io/badge/status-experimental%2C%20read--only-e67e22?style=flat-square)](#status-and-limits)
[![Rust](https://img.shields.io/badge/Rust-1.100-b7410e?style=flat-square&logo=rust&logoColor=white)](../../../rust-toolchain.toml)
[![Platform](https://img.shields.io/badge/platform-Linux-555?style=flat-square&logo=linux&logoColor=white)](#kernel-support)
<br>
[![Protocol](https://img.shields.io/badge/protocol-draft%201-0a7bbb?style=flat-square)](../../docs/xsfs-protocol.md)
[![Security](https://img.shields.io/badge/mutual%20TLS-1.3-6f42c1?style=flat-square)](#security)
[![Tests](https://img.shields.io/badge/tests-unit%20in%20CI%20%C2%B7%20VM%20by%20hand-30D475?style=flat-square)](#testing)
[![Kernel tested](https://img.shields.io/badge/kernel%20tested-6.18%20LTS-30D475?style=flat-square&logo=linux&logoColor=white)](#kernel-support)
[![License: crate](https://img.shields.io/badge/crate-MIT%20OR%20Apache--2.0-blue?style=flat-square)](#license)
[![License: module](https://img.shields.io/badge/kernel%20module-GPL--2.0-blue?style=flat-square)](#license)

[Status](#status-and-limits) ·
[Quick start](#quick-start) ·
[Reference](#reference) ·
[How it works](#how-it-works) ·
[Security](#security) ·
[Testing](#testing) ·
[Protocol](../../docs/xsfs-protocol.md) ·
[Plan](../../xs-kernel.md)

</div>

---

xsfs shares a folder from one Linux machine and mounts it on another. `ls`, `find`, `du`, `df`, `cp` and
every other program use it through ordinary system calls:

```console
$ sudo mount -t xsfs -o ro,nosuid,nodev,addr=192.168.1.10 nas.home.arpa:/media /mnt/media
$ findmnt -n -o SOURCE,FSTYPE /mnt/media
nas.home.arpa:/media xsfs
```

- **Native.** `xsfs.ko` is a kernel filesystem that talks to the server itself.
- **Always encrypted, both ends verified.** The server proves its name, and every client needs a certificate
  from your own authority. The kernel encrypts the traffic with kTLS.
- **Faithful metadata.** Sizes, allocated blocks, inode numbers, hard links, owners and times match the
  server's, so `du` and `df` agree with the original. Names are bytes and need not be UTF-8.
- **Fails cleanly.** A stalled request can be killed or times out, and a mount whose server has gone still
  unmounts.
- **A small, written protocol.** Seven operations, described on [one page](../../docs/xsfs-protocol.md), with
  sample frames that both the C and the Rust code are tested against.

## Status and limits

xsfs is a **feasibility release**: the first of the four gates in [its plan](../../xs-kernel.md#implementation-order-and-acceptance-gates).
It proves the design. It is not ready for data you depend on, and it has had no outside audit.

| Gate | Goal | State |
|---|---|---|
| 1. Feasibility | Mount an export over mutual TLS; survive cancelled requests and server loss | Done |
| 2. Read-only preview | Symlinks, large directories, host names | Open |
| 3. Writable beta | Writes, `fsync`, reconnects, two clients | Open |
| 4. General release | Locks, ACLs, `fstests`, arm64, a signed module | Open |

What to expect today:

- **Read-only.** There are no writes of any kind.
- **No reconnect.** When the connection or the server goes, calls on that mount fail with `EIO` until you
  unmount it and mount it again.
- **Symlinks** are listed, but the client cannot follow them.
- **The server keeps every file it has looked up open** until it stops, so a walk over a large tree needs a high
  open-file limit (`ulimit -n`).
- **No speed claims.** The client sends one read per page without batching, and nothing has been benchmarked
  against NFS yet.
- **Large directories are slow.** The server reads the whole directory again for each page of a listing.
- **An export is one filesystem.** Anything mounted below it is refused with `EXDEV`.

### Kernel support

A kernel module is built for one exact kernel, and in-kernel interfaces change between releases.

| Kernel | Result |
|---|---|
| 6.18 LTS (CachyOS 6.18.66, 6.18.69) | Builds; the [VM test](#testing) passes |
| 7.3.7 (CachyOS) | Builds; the VM test passed on 2026-12-18 |
| 7.4.0 (CachyOS) | **Does not build yet**: the signature of `getattr` changed |

All of them are x86-64. Other distributions and architectures are untested.

## Quick start

You need a Rust toolchain (rustup picks the [pinned version](../../../rust-toolchain.toml)), OpenSSL 3 or later for
the certificates, and on the client the headers and compiler of its running kernel.

### 1. Build

Run these from the root of the repository:

```sh
cargo build --release -p xsfs                # target/release/xsfs-server and xsfs-tlshd
make -C xs/kernel KVER="$(uname -r)"         # xs/kernel/xsfs.ko, on the client
```

### 2. Make certificates

One authority signs a certificate for the server and one for each client. Put the names and addresses that
clients use for the server in `subjectAltName`.

```sh
umask 077

# Your authority. Keep ca.key somewhere safe: it can admit new clients.
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -noenc \
    -keyout ca.key -out ca.pem -days 3650 -subj "/CN=xsfs CA" \
    -addext keyUsage=critical,keyCertSign

# The server
openssl req -x509 -CA ca.pem -CAkey ca.key -newkey ec -pkeyopt ec_paramgen_curve:P-256 -noenc \
    -keyout server.key -out server.pem -days 365 \
    -subj "/CN=nas.home.arpa" -addext basicConstraints=critical,CA:FALSE \
    -addext extendedKeyUsage=serverAuth -addext "subjectAltName=DNS:nas.home.arpa,IP:192.168.1.10"

# A client
openssl req -x509 -CA ca.pem -CAkey ca.key -newkey ec -pkeyopt ec_paramgen_curve:P-256 -noenc \
    -keyout client.key -out client.pem -days 365 \
    -subj "/CN=laptop" -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=clientAuth
```

The server needs `ca.pem`, `server.pem` and `server.key`. The client needs `ca.pem`, `client.pem` and `client.key`.

### 3. Serve a folder

Run the server as an ordinary user that can read the folder. It does not need root.

```sh
target/release/xsfs-server --cert server.pem --key server.key --client-ca ca.pem --export media=/srv/media
```

### 4. Mount it

```sh
sudo modprobe tls
sudo insmod xs/kernel/xsfs.ko
sudo target/release/xsfs-tlshd --ca ca.pem --cert client.pem --key client.key &    # runs the TLS handshakes

sudo mkdir -p /mnt/media
sudo mount -t xsfs -o ro,nosuid,nodev,addr=192.168.1.10 nas.home.arpa:/media /mnt/media
```

To undo it: `sudo umount /mnt/media`, stop `xsfs-tlshd`, then `sudo rmmod xsfs`.

## Reference

### `xsfs-server`

| Option | Meaning |
|---|---|
| `--cert FILE`, `--key FILE` | The server's certificate and private key, as PEM. Required |
| `--client-ca FILE` | The authority whose client certificates are accepted. Required |
| `--export NAME=DIR` | Share `DIR` as `NAME`. Required; repeat it to share more folders |
| `--listen ADDR:PORT` | Where to listen. Default `0.0.0.0:7470`, which is every IPv4 address |
| `--max-io BYTES` | The largest single read. Default 1 MiB |
| `--stall OP` | Never answer this operation. For tests |

### Mount options

The source is `HOST:/EXPORT`.

| Option | Meaning |
|---|---|
| `addr=IP` | The server's address. Needed when `HOST` is a name, because the kernel does not resolve names |
| `servername=NAME` | The name that the server's certificate must carry. Default `HOST` |
| `port=N` | Default 7470 |
| `timeo=SECONDS` | How long to wait for an answer, 1 to 3600. Default 30 |

### `xsfs-tlshd`

`xsfs-tlshd --ca FILE --cert FILE --key FILE` runs TLS handshakes for the kernel, as the client named by the
certificate. It must be running when you mount. The general agent for this job is `tlshd` from
[ktls-utils](https://github.com/oracle/ktls-utils); xsfs has not been tested with it.

### When a mount fails

`mount` prints the reason, and the server logs refused handshakes.

| Message | What to check |
|---|---|
| `no TLS handshake agent is running` | Start `xsfs-tlshd` on the client |
| `the server's certificate is not valid for NAME, or the server refused this client's` | The certificate's `subjectAltName`, `servername=`, and that both ends use the same authority |
| `"NAME" is not an IP address; give one with addr=` | Add `addr=` |
| `the server has no export "NAME"` | The name before `=` in the server's `--export` |

## How it works

```mermaid
flowchart LR
    subgraph client [Client]
        app[ls, cp, find] --> vfs[Linux VFS] --> ko[xsfs.ko]
        ko -. "handshake only" .-> tlshd[xsfs-tlshd]
    end
    subgraph server [Server]
        srv[xsfs-server] --> dir[(Exported folder)]
    end
    ko <== "xsfs protocol over kTLS, TCP 7470" ==> srv
```

1. `mount` makes `xsfs.ko` open a TCP connection to the server.
2. The kernel cannot run a TLS handshake, so it lends the socket to `xsfs-tlshd` through its
   [handshake upcall](https://docs.kernel.org/networking/tls-handshake.html). The agent checks the server's
   certificate, presents the client's, installs the session keys and gives the socket back.
3. From then on the kernel encrypts and decrypts by itself. Requests carry numbers, so several can be in flight.
4. File data goes through the page cache. Opening a file asks the server for its attributes again and drops cached
   pages if the file has changed.

| Part | Where |
|---|---|
| Kernel client | [`xs/kernel/`](../../kernel) |
| Server | [`src/server.rs`](src/server.rs), [`src/bin/xsfs-server.rs`](src/bin/xsfs-server.rs) |
| Handshake agent | [`src/tlshd.rs`](src/tlshd.rs), [`src/bin/xsfs-tlshd.rs`](src/bin/xsfs-tlshd.rs) |
| Protocol code | [`src/proto.rs`](src/proto.rs) in Rust, [`proto.h`](../../kernel/proto.h) in C |
| Specification | [`xs/docs/xsfs-protocol.md`](../../docs/xsfs-protocol.md) |
| Tests | [`xs/tests/xsfs/`](../../tests/xsfs) |

## Security

**What it does**

- TLS 1.3 only, from [rustls](https://github.com/rustls/rustls), with a certificate required from both ends.
- The server resolves one name at a time below the exported folder and never follows a symlink, so a request
  cannot leave the export.
- The server has no code that writes to an export.

**What it does not do**

- **Every admitted client can mount every export.** There are no rules for each client yet, and no revocation list.
  To shut one client out, replace the authority.
- **The server does not know which user is asking.** It hands out whatever its own account can read. The
  client's kernel then checks permissions with the server's numeric user and group IDs, so root on a client can
  read everything the server can.
- **There are no limits on connections or open files**, so an admitted client can exhaust the server.

Use it between machines you control, on a network you trust, and do not expose the port to the internet.

## Testing

```sh
cargo test -p xsfs            # the protocol code, and the server's rules
xs/tests/xsfs/run.sh          # everything, with a real mount in a virtual machine
xs/tests/xsfs/run.sh "$(uname -r)"    # the same, on another installed kernel
```

`cargo test` runs in CI on every change to `xs/`. **The VM test does not run in CI.** It needs QEMU, KVM, and
an installed kernel with its headers, and it is written for the CachyOS file layout. It loads nothing into your own kernel.

It boots a throwaway virtual machine, mounts an export and makes more than 40 checks. They compare the mounted tree
with the original, then try wrong names, untrusted clients, stalled requests, a killed server and unloading the
module.

## License

- **The Rust crate** (this folder) is licensed under either of [MIT](../../../LICENSE-MIT) or
  [Apache-2.0](../../../LICENSE-APACHE), at your option.
- **The kernel module** ([`xs/kernel/`](../../kernel)) is GPL-2.0. Its protocol header, `proto.h`, is GPL-2.0 or MIT.

xsfs is part of [xs](../../README.md), in the [xcalibur](../../../README.md) suite.

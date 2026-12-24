# mc: xs as the media source for mpimc and rpimc

**Goal.** Let mpimc (the phone and tablet media center) and rpimc (the Pi one)
read a library from a NAS through xs instead of NFS or SMB: list it, probe it
and stream from it, at home and away, with the security and speed xs already
has. Implemented in **the Rust xs** (`rs/`, as on the `iroh` branch,
`b933b37f`). The C++ xs is unchanged except that it reserves the new feature
bits so nobody reuses them.

**Where this comes from.** The mpimc spike (`~/Projects/mpimc/spike/README.md`,
S2 and S3, 2026-11-06/07) streamed and scanned freya's library from a Galaxy
Tab A11+ over NFS and SMB, with a Rust core (`spike/core/`) that is the client
this document plans to give an `xs://` scheme. Every number below is from those
runs unless it says otherwise.

---

## 1. Why not NFS and SMB

What the spike ran into, and what xs would do instead:

| Problem with NFS / SMB from a phone | Seen in the spike | xs |
|---|---|---|
| **NFS needs privileged ports.** An app can't bind below 1024, so `secure` exports (freya's tv and anime) refuse it. | Only `movies` (exported `insecure`) worked over NFS. | No ports to bind: iroh dials out. |
| **Identity.** NFS reads as `nobody`, so `rw-r-----` files fail; SMB needs a guest mapping (`map to guest = Bad User`) or the owner's password in the app. The Samba guest couldn't read 40 folders. | 1 film unreadable over NFS; 4 tv and 36 anime folders refused over SMB. | The server reads as the user who runs it; the phone is a key on an allowlist, not a password. |
| **No encryption.** NFSv3 is clear text; a Samba guest session is unsigned and unencrypted. | — | QUIC with TLS 1.3, always. |
| **Home only, one address.** Both need the server's LAN address; after a Wi-Fi drop the tablet rejoined another network where freya's 192.168.1.99 was unreachable. | S2 Wi-Fi drop test. | Dial by public key: iroh finds the server on any network, directly or through a relay, and QUIC moves the connection when the phone's address changes. |
| **Rust SMB client gaps.** The `smb` crate had Nagle on (every request waited for a delayed ACK), loses a reply now and then during sustained reads (a 4 s freeze until the core reopens), can't log in anonymously, and can't list Samba's shares (it proposes only NDR64). | All four, patched or worked around in `spike/core/vendor/`. | One protocol we own, on both ends. |
| **Directory walks cost round trips.** SMB ~40–55 ms per directory one at a time (open, query, close), NFS ~4 ms (READDIRPLUS); a share takes 1–3 s only with 8 directories in flight. | tv: 466 directories, 11,496 files. | One request walks the whole tree on the server, in parallel, and streams the entries back. |
| **Probing reads over the network.** libavformat on the phone reads 0.2–5.8 MB per file: 1.6 GB and 7.9 min for 1,015 films. | S3 probe runs. | The server probes its own files: milliseconds each, a few hundred bytes back. |
| **No change notification.** A phone has to rewalk to see new files. | — | The server watches the tree and sends changes. |

What NFS and SMB did well, which xs must match: opening a file in ~50 ms,
single-stream reads at link speed (147–207 Mbit/s on the tablet's good link),
random access with cheap cancellation (mpv abandons a request on every seek),
and 4K remuxes at 89–102 Mbit/s with no stalls on a good link.

---

## 2. What xs already has, and what is missing

**Has** (Rust port): a framed wire protocol with HELLO and feature-bit
negotiation (`xs-wire`); a parallel scanner; a listing feature (`PF_LIST`,
`F_LIST_ENTRY`); zstd; XXH3; a bandwidth token bucket and keep-alives
(`PF_IO_CONTROL`); **xs-helper**: iroh transport, ed25519 identities, an
allowlist of peer IDs, relay then hole-punched direct path, QUIC streams
(`DATA_STREAMS` already spreads data over several); Rust code that builds for
Android and iOS (iroh does).

**Missing** for a media client:

1. **Random access.** Every session is a whole-tree transfer (roles `S` and `R`:
   DIR, NEED, DATA). A player needs `read_at(file, offset, len)`, many in
   flight, each cancellable.
2. **A long-lived session.** A transfer ends; a media session stays open for
   hours, with requests coming and going.
3. **An embeddable client.** xs-rs is a CLI that spawns `ssh` or `xs-helper`; a
   phone app can't spawn processes. It needs a library: connect, list, read.
4. **Read-only exports.** Named roots ("movies" → `/mnt/raid6/movies`), never
   writable, with no way out of them.
5. **Server-side probe**, **change notification**, **pairing** and
   **discovery** for first contact.

---

## 3. Design

### 3.1 The access session

A new session kind, **role `A`** (access), negotiated by a new feature bit.
HELLO stays as it is: role byte, feature word, options. A server without the
bit rejects role `A` as an unknown role (xs-rs answers any role but `R` and `S`
with a fatal "malformed hello options or role", `xs-rs/src/lib.rs`; the C++ xs
is to be checked, MC0), and the client reports that the server is too old.

**One QUIC stream per request.** Over iroh, after HELLO on the first
bidirectional stream, the client opens a new bidirectional stream for each
request. This is the whole concurrency and cancellation story:

- Many reads in flight are many streams: no head-of-line blocking, no request
  IDs, no multiplexing code.
- **Cancelling is resetting the stream** (`RESET_STREAM` / `STOP_SENDING`). The
  server stops reading the file for it. This is what the spike's core had to
  build by hand for NFS: an RPC cut off mid-reply left the connection with half
  a reply in its socket and hung every later read on it.
- A slow or failed request affects only its own stream.

Over a plain byte stream (ssh, stdio, `--local-peer`) the access session is not
offered in the first version (§8). Everything a phone and a Pi need runs over
iroh.

*2026-12-15:* a read-only session over a plain byte stream now exists apart from
role `A`: `xs-rs --browse` (`xs/rs/xs-browse`), started through ssh like
`xs-rs --server`, with request ids and CANCEL on one stream (STAT, LIST, READ,
STATFS). xxplorer mounts it for its remote view (xxplorer `plan.md` §11). It is
the ssh counterpart this section leaves out, not role `A`: no feature bit, no
exports or pairing, and the remote user's own permissions.

### 3.2 Requests

Each request stream carries one request frame from the client and one or more
response frames back, then the server finishes the stream. Frames use xs-wire's
existing header (u32 length, u8 type) and encoding (LEB128, strings). Paths are
relative to a root, '/'-separated, raw bytes (like `path_bytes_hex` elsewhere
in xs, names need not be UTF-8).

| Request | Response | Notes |
|---|---|---|
| `ROOTS` | the exported roots: name, a kind hint (`movies`, `shows`, `anime`, free text), whether watched, whether probing is available | What the server offers this client (per-ID roots, §3.5). |
| `STAT root path` | attributes: type, size, mtime, file identity (device, inode, ctime) | Identity lets a client notice a replaced file. |
| `LIST root path recursive` | a stream of entries (path, type, size, mtime, identity), then an end frame with counts and **every directory it could not read** | The server walks with its parallel scanner. One round trip for a whole share. Reuses `F_LIST_ENTRY`'s encoding where it fits. |
| `OPEN root path` | a handle, size, identity | Resolves the path once, keeps the file open (§3.4). |
| `READ handle offset length` | the bytes, in frames of at most 1 MiB, then end | Length up to 16 MiB. No zstd by default: video doesn't compress, and a frame of raw bytes costs the server nothing to prepare. A client may ask for zstd per request (subtitles, NFOs). |
| `CLOSE handle` | — | Handles also close when the session ends. |
| `PROBE root path` | rpimc's `Probe` as JSON (codec, size, exact frame rate, bit depth, HDR10 / HLG / Dolby Vision profile, audio, subtitles, chapters, duration), or an error | Separate feature bit; the server needs libavformat or ffprobe (§3.6). |
| `WATCH root [cursor]` | a stream of changes (added, changed, removed, renamed paths), each with a cursor; open as long as the client wants | Separate feature bit (§3.7). |

**Errors** are a frame with a code and text, and the codes distinguish **a
refusal** (no such path, not readable, outside the root, handle unknown) from
**a failure** (I/O error, server busy). The spike's core retries failures for up
to 60 s and gives up on refusals at once: before that distinction, an
unreadable file spent the whole 60 s retrying.

### 3.3 Reads, read-ahead and throughput

- **The client keeps several reads in flight** (the spike: 4 reads of 1 MiB, or
  16 of 256 KiB for mpv's synchronous demuxer; one read at a time loses a third
  of the throughput on Wi-Fi).
- **The server reads ahead** on its side too: `posix_fadvise(SEQUENTIAL)` /
  `readahead` on each handle, and an optional per-handle prefetch of the next
  window, so a NAS's spinning disks stay ahead of the network.
- **QUIC flow control** sized for one 4K remux at ≥ 200 Mbit/s with 20–40 ms of
  Wi-Fi round trip (≥ 1 MB stream window, ≥ 4 MB connection window), checked on
  the tablet against the NFS and SMB numbers.
- Encryption on the phone is AES-GCM with ARMv8 crypto instructions; measure
  CPU per 100 Mbit/s against the spike's 42–54% of a core for playback.

### 3.4 Handles and file identity

`OPEN` returns a server-side handle so a read doesn't resolve a path. A handle
holds an open file descriptor, so a file renamed or replaced while playing keeps
playing the old one (as NFS and SMB do). The server caps open handles per
session (default 64) and closes the least recently read one past it; a read on a
closed handle returns a refusal, and the client reopens. Handles don't survive
a reconnect: the client reopens by path and checks the identity it remembered.

### 3.5 Server, exports and security

`xs-rs serve` (and `xs-helper listen --serve`, reusing its iroh endpoint and
key) runs **as the user who owns the media**, so permissions are that user's,
not `nobody`'s.

Configuration, `~/.config/xs/serve.toml`:

```toml
[roots]
movies = { path = "/mnt/raid6/movies", kind = "movies", watch = true }
tv     = { path = "/mnt/raid6/tv",     kind = "shows",  watch = true }
anime  = { path = "/mnt/raid6/anime",  kind = "anime",  watch = true }

[clients]
# endpoint IDs (public keys), added by pairing; each sees only its roots
"7f3c…" = { name = "sanjee's tablet", roots = ["movies", "tv", "anime"] }
```

- **Read-only.** The access session has no request that writes.
- **No way out of a root.** Paths are resolved below the root with
  `openat2(RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS)` on Linux (and the
  equivalent component walk with `O_NOFOLLOW` elsewhere); `..`, absolute paths
  and symlinks that leave the root are refusals. xs's destination-anchoring code
  (`src/destination.cpp`) is the model.
- **Only listed clients.** As xs-helper's `--allow` today; unknown IDs are
  refused before HELLO.
- **Limits.** Concurrent requests per session (default 64), open handles (64),
  per-client bandwidth (the existing token bucket), idle sessions closed after a
  configurable time with keep-alives as `PF_IO_CONTROL` has them.

### 3.6 Server-side probe

The server has the file on its own disk, so probing there costs milliseconds and
sends only the answer. On the tablet, probing 1,015 films over NFS took 7.9 min
and read 1.6 GB; on the server it should take seconds.

- Same fields and names as rpimc's `library::probe::Probe` (rpimc's scanner and
  mpimc's must be able to store it unchanged), so the spike's
  `check-probes.py` can compare it with ffprobe.
- Implementation: link libavformat through `ffmpeg-next`/`ffmpeg-sys` behind a
  cargo feature, or run `ffprobe` as rpimc does. Linking avoids a process per
  file; ffprobe avoids a build dependency. Either way the server is a separate
  binary from the phone's client, so FFmpeg's licence (LGPL) applies only to the
  server build.
- `PROBE` runs with bounded parallelism (default 4) so a phone's first scan of a
  big library can't saturate the NAS; results are cached by file identity.

### 3.7 Change notification

`WATCH` turns a rescan into a stream of changes, so a phone that reconnects
asks "what changed since cursor N" instead of walking 11,000 files.

- The server watches each watched root with inotify (Linux; fanotify for whole
  file systems where allowed), FSEvents on macOS.
- It keeps a bounded journal of changes per root with a monotonic cursor (in
  memory, and on disk so a server restart doesn't force every client to
  rewalk). A client whose cursor is older than the journal gets "rewalk"
  instead of a partial list.
- Network shares mounted on the server (no inotify) are marked unwatched in
  `ROOTS`, and clients rewalk them.

### 3.8 The client library

A new crate, **`xs-access`**, for embedding: no process spawning, no ssh, no
CLI. Async (tokio), on iroh in-process (the step xs-helper's README already
names: "give xs-rs an in-process iroh transport").

```rust
let client = xs_access::Client::new(secret_key)?;               // this device's identity
let server = client.connect(server_id).await?;                   // by public key, any network
for root in server.roots().await? { … }
let mut entries = server.list("tv", "", Recursive::Yes).await?;  // a stream of entries
let file = server.open("movies", "Dune (2021)/Dune.mkv").await?;
let bytes = file.read_at(offset, len).await?;                    // drop the future: the stream is reset
let probe = server.probe("movies", "Dune (2021)/Dune.mkv").await?;
let mut changes = server.watch("tv", cursor).await?;
```

- **Cancel-safe by construction**: dropping a request future resets its stream.
- **Rides out outages** the way the spike's `RemoteFile` does: transport
  failures retry with backoff for up to 60 s (reconnecting by ID, reopening
  handles), refusals return at once. QUIC's own path migration covers a phone
  moving between Wi-Fi networks or to cellular without a reconnect at all.
- **A C API** in the same shape as the spike core's `ffi.rs`, so mpimc's Android
  JNI glue and its Swift code can use it, and so an mpv stream protocol
  (`mpv_stream_cb_add_ro`) can read straight from it.
- Builds for `aarch64-linux-android`, `aarch64-apple-ios` and the desktops, and
  stays out of xs-rs's default build like xs-helper (iroh is large).

### 3.9 Pairing and discovery

**Pairing**, once per device: `xs-rs serve pair` prints a QR code (the server's
endpoint ID and a one-time code, valid for 10 minutes). The phone scans it,
connects by ID, and sends a `PAIR` request with the code and a name; the server
adds the phone's ID to `[clients]` with the roots the owner chose. After that
the phone only needs the server's ID.

**Discovery** for "find my server" before pairing, and for the shortest path
after it:

- iroh's local-network discovery finds paired servers on the LAN by ID.
- The server also advertises `_xs._udp` over mDNS with its endpoint ID in a TXT
  record and its name as the instance, so a phone can list servers to pair with
  (the spike found freya's SMB advert in ~300 ms through Android's NsdManager,
  and through the `mdns-sd` crate under a Wi-Fi multicast lock).
- Away from home, iroh's global discovery and relays find the server by ID.

---

## 4. Targets

Measured on the Galaxy Tab A11+ against freya, like the spike, at a strong link
(234–292 Mbit/s) and the weak one it also saw (19–60 Mbit/s):

| What | NFS / SMB in the spike | xs target |
|---|---|---|
| Connect (LAN, already paired) | SMB session 75–223 ms, NFS mount 21–193 ms | ≤ 100 ms direct; relay first, then direct within 1 s |
| Open a file | NFS 30–150 ms, SMB 48 ms | ≤ 30 ms |
| Read throughput, 4 in flight | 147–207 Mbit/s (link-bound) | ≥ 90% of NFS on the same link |
| 4K remux, 89–102 Mbit/s, 60 s with seeks | no stalls on the strong link | no stalls; seeks ≤ 0.5 s |
| Walk tv (466 dirs, 11,496 files) | SMB 2.1 s with 8 in flight, 25.9 s one at a time | ≤ 1 s, one request |
| Probe 1,015 films | 7.9 min, 1.6 GB over Wi-Fi | ≤ 60 s, ≤ 2 MB |
| Wi-Fi off for 5 s mid-film | survives (core retries 60 s) | survives without a reopen when the address doesn't change |
| Phone CPU during 4K playback | 42–54% of a core | ≤ NFS + 10 points |
| Away from home | impossible | plays a 1080p film through a relay or direct path |

---

## 4a. What is built (2026-12-23)

`xs/rs/xs-access` has the server and the client, and `xs-helper serve` runs the server with
`~/.config/xs/serve.toml`. It departs from section 3 in these points:

- **No role `A` and no feature bits.** The bits named for it are taken, and HELLO's word is full.
  All clients come over iroh, so the session has a protocol name of its own in the TLS handshake,
  `xs-access/1`. The C++ xs never sees it. A client also offers xs-helper's names: a helper that
  serves transfers takes one of those, and the client says at once that no folders are offered.
- **`xs-helper serve`, not `xs serve`.** The helper has the endpoint and the key, and xs stays
  without iroh.
- **Links are resolved by xs itself**, name by name from the root's descriptor and without following
  any, on Linux and macOS alike, in place of `openat2`. A link that stays in its root works.
- **`LIST` names a linked folder and does not go into it**, so a link to a folder above is no loop.
- **`WATCH` names folders to list again**, not files that were added or renamed. Systems merge, repeat
  and lose events, and a folder's listing settles all of that. The server keeps a fingerprint of every
  folder in place of a journal of events, so a cursor never gets too old, and what changed while the
  server was stopped is found when it starts. "Rewalk" is said when the record is new, or when the
  names of what changed would take over 1 MiB. Changes in the 30 seconds before a stop may be told twice.
- **A key in serve.toml that it does not know is refused.**
- **Paired devices go into `paired.toml`** beside serve.toml, which its owner writes and the server
  does not. The code reaches the running server through a private file. A device that is not known can
  connect only while a code waits, and then only to use it.

Not measured yet: the targets of section 4, which need the tablet and freya.

---

## 5. Stories

Format as in xs's backlogs: **ID — title (size).** Acceptance criteria are
checkboxes. S ≤ 1 day, M ≤ 3 days, L ≤ 1 week.

**MC0 — Reserve the protocol (S).**
- [ ] Feature bits allocated after `DATA_STREAMS` (bit 40): `ACCESS` (41), `ACCESS_PROBE` (42), `ACCESS_WATCH` (43), `ACCESS_PAIR` (44), in `xs-wire/src/consts.rs` and reserved in the C++ `src/common.h`.
- [ ] Role `A` and the new frame types numbered after `APP_END` (40), with codec round-trip tests in `xs-wire`.
- [ ] A C++ server and an older xs-rs refuse role `A` cleanly; the client reports "server too old".

**MC1 — Access server, read path (L).**
- [x] `xs-rs serve` with `serve.toml` roots, iroh endpoint, allowlist; `ROOTS`, `STAT`, `OPEN`, `READ`, `CLOSE`, one stream per request.
- [x] Resetting a request's stream stops the server's work on it (test: reset mid-read, the next read on a new stream succeeds at once).
- [x] Paths can't leave a root: `..`, absolute paths, symlinks out of the root, and magic links are refused (tests for each).
- [x] Errors carry refusal vs failure codes.

**MC2 — Client library (L).**
- [x] `xs-access` crate with the API in §3.8, cancel-safe, retrying failures for up to 60 s and returning refusals at once.
- [ ] C API (`xs_access_*`) and a header; builds for Android and iOS.
- [ ] Integration test: server and client in one process; a fault-injection test drops the connection mid-read and changes the client's address.

**MC3 — Listing (M).**
- [x] `LIST` walks with several threads and streams entries, and names the directories it cannot read.
- [ ] On freya: tv (11,496 files) listed in ≤ 1 s to the tablet, and matching the spike's `walk` count exactly.

**MC4 — mpimc integration (M).** *(in mpimc, against MC1–MC3)*
- [ ] `xs://<server-id>/<root>/<path>` in the spike core's `RemoteFile`, `walk` and `discover`, beside `smb://` and `nfs://`.
- [ ] Both byte paths (mpv stream callbacks and the loopback server) play from it; the S2 matrix (`s2.sh paths`, `drop`) and the S3 scan run unchanged with `xs://` URLs.
- [ ] The §4 targets for open, throughput, remux playback, seeks and the Wi-Fi drop are measured and written up beside NFS and SMB.

**MC5 — Server-side probe (M).**
- [ ] `PROBE` returns rpimc's `Probe` fields; `check-probes.py` finds them equal to ffprobe on all of freya's films.
- [ ] 1,015 films probed from the tablet in ≤ 60 s; bounded parallelism; cached by file identity.

**MC6 — Change notification (M).**
- [x] `WATCH` with a cursor; inotify on Linux, FSEvents on macOS; the record of folders persisted.
- [ ] A file added, renamed or removed on freya reaches a watching phone within 2 s; a stale cursor gets "rewalk".

**MC7 — Pairing and discovery (M).**
- [x] `xs-helper pair` shows a QR code; `PAIR` adds the client with chosen roots; a used or expired code is refused.
- [ ] `_xs._udp` advertised with the endpoint ID; a phone lists it within 1 s on the LAN.

**MC8 — Away from home (S).**
- [ ] The tablet on a different network (phone hotspot) plays a 1080p film from freya; the path (relay or direct) and throughput are recorded.
- [ ] Moving the tablet from home Wi-Fi to the hotspot mid-film doesn't stop playback for longer than the cache covers.

---

## 6. Tests

- **Wire**: codec round trips for every new frame (`xs-wire`), and refusal of
  role `A` by servers without the bit (against the C++ xs too, as the existing
  `tests/*wire_test.py` do for other features).
- **Security**: path escape attempts, unknown client IDs, a client asking for a
  root it wasn't given, oversized requests, too many handles or streams.
- **Faults**: connection drop mid-read, server restart, address change,
  a file replaced during playback (the old one keeps playing), a stream reset
  under load.
- **Media**: the mpimc spike's harness (`spike/android/scripts/`) with `xs://`
  URLs: playback matrix, A/B byte paths, Wi-Fi drop, scan and probe, and the
  screenshot checks that catch black screens.

---

## 7. Not in this plan

Writing (uploads, deleting, saving play state to the NAS); transcoding;
serving to browsers (HTTP); thumbnails and artwork beyond reading local files
(`poster.jpg` is just another `READ`); multi-user accounts beyond one ID list
per server; the C++ xs implementing any of it.

## 8. Open questions

- **Access sessions over ssh or stdio.** rpimc on the LAN could use xs over ssh
  without iroh, but one byte stream needs request IDs and a cancel frame instead
  of QUIC streams. Is iroh-only acceptable for the Pi too?
- **Relays.** n0's public relays carry the first second of every connection and
  all of it when hole punching fails. Self-host one for the NAS, and what
  bandwidth do public relays allow for a film?
- **Probe dependency.** Link libavformat in the server (fast, a bigger build) or
  run ffprobe (simple, a process per file)? Measure both on freya.
- **Handles across reconnects.** Reopen by path and check identity (planned), or
  let a handle survive a short reconnect window on the server?
- **iOS.** Background networking limits for scanning and `WATCH`, and whether
  iroh's local discovery needs the multicast entitlement there.

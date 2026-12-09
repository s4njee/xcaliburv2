# xs-rs feature backlog: large additions

Ideas for big features, beyond copying a tree once the way rsync does. Written 2026-12-08.

This is a list of candidates to choose from, not a plan. Other documents cover the rest:

| Document | What it covers |
|---|---|
| [rs/backlog.md](rs/backlog.md) | rsync parity: the options and behaviour that make `alias rsync=xs-rs` safe. `--link-dest`, `--inplace`, backups and the rest of P1 and P2 belong there, not here. |
| [backlog-optimize.md](backlog-optimize.md) | Speed, CPU, memory, wire bytes. |
| `backlog-mount.md` (branch `mount/serve-fs`) | A Linux tree as a read-only Windows drive, over WinFsp. In progress. |
| `mc.md` (branch `iroh`) | xs as the media source for the phone and Pi media centres, over iroh/QUIC. Planned. |
| [backlog-gui.md](backlog-gui.md) | The two-pane transfer app's engine contract, written against the C++ engine. |

Each idea below says:

- who it is for;
- what it builds on that exists today;
- a sketch of how it could work;
- the hard parts;
- a size: M (a few weeks) or L (a month or more), XL (several months).

Rust only: every idea is for `rs/xs-rs`.

## What xs-rs already gives a feature to build on

- **A parallel walk and a parallel receiver.** Listings go out per directory. NEEDs come back per directory. Workers read and write.
- **Its own wire protocol** (`xs-wire`): framed, feature-negotiated, with room for new frame types and feature bits.
- **Reach.** It runs over ssh with remote lookup, `--install` and rsync fallback.
- **Transfer machinery.** Adaptive zstd, delta above 1 MiB, resume prefixes, sparse files, xattrs, ACLs and hard links.
- **Bounded memory** after S1, S3, R1 and R2 (research-performance.md §15): a 400k-file copy fits in about 40 MiB on the Pi stand-in.
- **A request/response mode under construction** on `mount/serve-fs` (`--serve-fs`). Many of the ideas below need the same thing: many small requests in flight, each answered by id.

---

## 1. Knowing what changed without walking

The biggest tree here is a raidz2 pool with about 33M inodes. A no-op of a tree that size costs a full walk of the source and a full `lstat` of the destination, even when nothing changed. These ideas make a no-op cost what changed, not what exists.

### F1. Change journals as the source of the walk

**For.** Large, mostly static trees: libraries and backups. Every repeated run on them.

**Sketch.** The sender asks the filesystem what changed since the last run's marker. It then lists only the directories that changed, and marks the others "unchanged since marker M".

| Filesystem | What it offers |
|---|---|
| ZFS | `zfs diff` between two snapshots, or a snapshot plus the live dataset |
| btrfs | `find-new` by generation number |
| APFS | FSEvents history, with an event id as the marker |
| NTFS | The USN journal (for when the sender is on Windows) |
| ext4 and the rest | No journal. Fall back to a full walk. |

The receiver must trust that its copy still matches the marker. So the marker is stored on both ends with the run's result. A receiver that has been changed since (detected by its own journal, or by a cheap root check) forces a full run.

**Hard parts.**
- Making the trust model safe. A wrong "unchanged" silently skips data.
- `zfs diff` needs snapshot permissions.
- FSEvents coalesces events, and its history can be lost.

**Size.** L.

### F2. A persistent index of the destination

**For.** No-ops and small updates into a slow or cold destination: a Pi's SD card, a NAS of spinning disks.

**Sketch.** The receiver keeps a compact index of what it last wrote: path, size, mtime and mode per entry, plus each directory's own mtime and inode. A directory whose mtime and inode still match the index is not re-listed. Its entries are answered from the index.

This is the receiving-side half of F1, and it works on any filesystem. It can live in one file under the destination root, or in `~/.cache/xs`.

**Hard parts.**
- Directory mtimes miss changes inside files edited in place. So it is safe only for the quick-check comparison xs-rs already uses (size + mtime), and only when nothing else writes into the destination.
- An index as an opt-in mode with that rule stated is honest. A silent default is not.

**Size.** M.

### F3. Watch mode: continuous one-way sync

**For.** A working tree mirrored to another machine as it changes. A camera or download folder drained to the NAS. The Pi as a sync target.

**Sketch.**
- `xs-rs --watch src/ host:dst/` runs one normal transfer first.
- It keeps the session open, watches the source (inotify, FSEvents), debounces for a second, and sends listings for only the directories that changed.
- The receiver keeps its state for the session.
- A dropped connection reconnects and runs one catch-up transfer.

**Builds on.** The per-directory DIR/NEED protocol already works one directory at a time, so a watch event maps onto it naturally. The mount branch's keepalive and reconnect (NET-2) are the same problem.

**Hard parts.**
- inotify needs one watch per directory, and limits run out on million-directory trees. fanotify with `FAN_REPORT_DFID_NAME` avoids that but needs privileges.
- Rename storms.
- Files still being written: wait until they are closed or stable.

**Size.** L.

---

## 2. Backup, history and integrity

### F4. Snapshot after a run, snapshot before a run

**For.** Anyone backing up to ZFS or btrfs, which is this lab's NAS.

**Sketch.**
- `--snapshot-dest=NAME` takes a snapshot of the destination dataset after a successful run. That gives versioned backups with no hard-link farms and no extra space.
- `--snapshot-source` takes a snapshot of the source first and sends from it, for a consistent point in time while files keep changing.
- Retention rules (keep 24 hourly, 30 daily and so on) are a separate small command.

**Builds on.** Nothing in the protocol: the receiver runs the snapshot command at the end, with the run's exit code deciding.

**Hard parts.**
- Permissions (`zfs allow`).
- Mapping a path to its dataset.
- Doing nothing harmful on filesystems without snapshots.

**Size.** M.

### F5. Verify and scrub

**For.** Long-lived copies: is the backup still what was sent? It catches bitrot, a bad cable, a lying disk.

**Sketch.**
- `xs-rs verify src/ host:dst/` walks both ends as a no-op would. It then hashes every file on both sides in parallel, on each machine's own workers, with no file data on the wire. It prints the files that differ.
- `--manifest` writes each file's hash beside the run's result, so a later `verify --manifest` checks the destination alone, with no source needed.

**Builds on.** `-c` already hashes on both ends. Verify is that, made parallel, resumable and reported rather than acted on.

**Hard parts.**
- Throttling, so a 5 TB scrub does not starve the machine (backlog-optimize D2).
- Resuming a scrub that was interrupted.

**Size.** M.

### F6. A deduplicating backup store

**For.** Many versions of large trees with little change between them: disk images, VM images, Time Machine bands, build trees.

**Sketch.** A destination mode where files are stored as content-defined chunks in a content-addressed store, with a small manifest per run, as restic and borg do.
- `xs-rs backup src/ host:store/` sends only chunks the store does not hold.
- `xs-rs restore store@run path/` reads them back.
- The xs-rs protocol carries chunk hashes instead of rsync blocks, so a delta against any earlier version (not just the file of the same name) is free.

**Hard parts.**
- It is a new product with its own format, garbage collection, locking and repair.
- Restic, borg and kopia exist. This pays only if it is much faster, which the xs-rs walk and pipeline may make it, or if it combines with F1 so a backup of 33M unchanged inodes takes seconds.

**Size.** XL.

### F7. Encryption at rest for an untrusted destination

**For.** An off-site copy on a friend's NAS or a rented box.

**Sketch.** The sender encrypts file contents, and optionally names, with a key the receiver never sees. The receiver stores opaque files. Restoring runs in the other direction with the key. This is simplest on top of F6's store, and much harder for plain trees, because of names, sizes and delta.

**Size.** L on top of F6. XL alone.

---

## 3. Transports and reach

### F8. iroh/QUIC transport

Planned in `mc.md` on the `iroh` branch:

- dial a server by public key, through NAT or a relay;
- connection migration when a phone changes network;
- TLS 1.3 always;
- no sshd.

The same transport would serve plain transfers: `xs-rs src/ iroh:KEY/dst/` from a laptop anywhere, with no port forward and no VPN. That reuse is the reason to write it as a transport under the whole engine, not only for the media source.

**Size.** L.

### F9. Direct TCP with TLS, and several streams

**For.**
- The Pi, where sshd is a large share of the CPU per byte (PI-4).
- 10 GbE and faster, where one ssh stream with AES-GCM caps the C++ engine at 8–9 Gb/s.

**Sketch.**
- ssh starts the server as today, and the two ends agree on a one-time key over that channel.
- The data then flows over direct TCP connections with TLS (or a lighter AEAD), one per worker if the link needs it.
- ssh remains the authentication and the fallback. This is NET-4 on the mount branch, generalised.

**Hard parts.**
- Firewalls.
- Making it safe by default: never send in clear text, and never trust a connection that has not proved the key.

**Size.** M for one stream. L with several.

### F10. A long-running xs server with keys and exports

**For.**
- Machines that serve many clients: the NAS, the media centre, the mount.
- Clients that cannot run ssh: phones, Windows without OpenSSH.

**Sketch.**
- `xs-rs serve --config exports.toml` declares named exports (path, read-only or read-write, which keys may use them) and listens on iroh, TLS or a Unix socket.
- Transfers, mounts and media requests all go through it.
- It is not the rsync daemon (P3 refuses `rsync://`): it is xs-rs's own protocol, with keys instead of passwords.

**Builds on.** `--serve-fs`, F8 and F9.

**Size.** L.

### F11. Remote to remote

**For.** Copying between two servers from a laptop: NAS to off-site, or one VPS to another.

**Sketch.** `xs-rs hostA:src/ hostB:dst/` starts a sender on A and a receiver on B. If B can reach A, the data goes directly over F9, and the client only watches. Otherwise it is relayed through the client. rsync refuses this form.

**Size.** M with the relay. L with direct connections.

### F12. Object storage as an endpoint

**For.** Off-site copies to S3-compatible storage, B2 or R2.

**Sketch.** A destination (and source) backend that maps a tree onto keys. The walk, filters, progress and parallelism stay. Metadata goes in object metadata or a sidecar index (F2), since object stores have no mtime you can set.

**Hard parts.**
- rclone is mature here. The case for this is reusing xs-rs's pipeline and memory bounds on huge trees, plus F6's store as an object layout.

**Size.** L.

### F13. Windows as a first-class end

**For.**
- Game and media libraries used from Windows.
- The mount's users, who will want to copy as well as browse.

**Sketch.** Port the engine's libc calls behind a platform layer. The mount branch already builds the client side for Windows (WIN-1). Map names Windows cannot represent (WIN-3), ACLs and attributes.

**Size.** L.

---

## 4. Access instead of copy

### F14. Mounts beyond the first

`backlog-mount.md` builds a read-only Windows drive with a block cache and pinned folders. Next steps:

- **The same mount on Linux and macOS**, over FUSE and macFUSE (or FSKit). The protocol and cache are the same. Only the filesystem glue changes.
- **Writes.** Write-back through the cache, with conflict detection against the server's file identity (SRV-10).
- **Offline edits** that sync when the server returns, which leads to F15.

**Size.** M per platform. L for writes.

### F15. Two-way sync

**For.** Two machines that both change the same tree: a laptop and a desktop, or a working tree on two hosts.

**Sketch.**
- Each side keeps the state of the last sync (F2's index, on both ends).
- A run compares each side with that state, applies one-sided changes in the right direction, and reports conflicts. It does not guess at them.
- Deletions propagate only when the other side is unchanged since the last sync.

**Hard parts.**
- Conflict semantics, renames, case-insensitive filesystems, and clocks.
- backlog-gui.md says plainly that two panes do not imply this. It is a different product promise, and Unison and Syncthing show how much care it needs.

**Size.** XL.

### F16. The media source

Planned in `mc.md`:

- the server walks, probes and streams media for the phone and Pi media centres;
- it answers probes from its own disk in milliseconds instead of the client reading megabytes per file.

It depends on F8 and on the request/response session from the mount branch.

---

## 5. Running it day to day

### F17. Named jobs, schedules and history

**For.** Anyone with more than one recurring copy: nightly NAS to off-site, the Pi's backup, the camera drain.

**Sketch.**
- Jobs live in `~/.config/xsync/jobs.toml`, each a source, a destination, options and a schedule. `xs-rs run nas-offsite` runs one.
- `xs-rs schedule` writes the systemd timer or launchd plist, rather than running a scheduler of its own.
- Each run's result goes in a small local history: start, end, files, bytes, errors and exit code. `xs-rs history` and `xs-rs status` read it.
- Notifications on failure only, through the platform's notifier or a command hook.

**Builds on.** P1-15's personal defaults and P2-4's log files.

**Size.** M.

### F18. Plan, review, apply

**For.** Destructive runs (`--delete` on a big tree), and anyone who wants to see before they leap.

**Sketch.**
- `xs-rs --plan plan.json src/ dst/` does everything but write: the itemized changes, bytes to send, deletions.
- `xs-rs --apply plan.json` carries it out, and refuses if either side changed since the plan.
- A deletion guard stops a run that would delete more than N files or N% of the destination unless it is confirmed. That catches the classic empty-source mistake.

**Builds on.** `-n` and itemized output already exist. GUI story G-13 asks for read-only plans.

**Size.** M.

### F19. Pause, resume, and restart after a crash

**For.** Multi-hour transfers over unreliable links, and laptops that sleep.

**Sketch.**
- Pause holds the workers and lets the queues drain.
- A journal records finished directories as they complete. After a crash or a lost connection, a restart skips them without re-listing them, and resumes partial files from their verified prefixes (resume already exists per file).

**Builds on.** GUI stories G-11 and G-12 designed this for the C++ engine. The ideas port.

**Size.** M–L.

### F20. A live dashboard and runtime controls

**For.** Long runs watched by a person.

**Sketch.**
- A full-screen TUI with per-worker activity, the rate over time, what is slow and the remaining estimate.
- Keys change things live: rate limit, worker count, pause.
- The same events as a JSON stream for the GUI (docs/app-protocol.md), and a metrics endpoint for long jobs on servers.

**Builds on.** The NERV-coloured progress display.

**Size.** M.

---

## 6. Moving data in new shapes

### F21. Archives as endpoints

**For.**
- Sending a tree into a single archive on the far side, or out of one.
- Backups to filesystems that hate small files.
- Shipping a tree to a host without xs-rs.

**Sketch.** `xs-rs src/ host:backup.tar.zst` and `xs-rs host:backup.tar.zst dst/`. A tar or zip stream is treated as a destination or source, with the same walk, filters and progress. The C++ engine had archive packing (P3 in rs/backlog.md). This would be a cleaner version on the xs-rs pipeline.

**Size.** M.

### F22. Deduplicate within a transfer

**For.** Trees full of identical files: build outputs, photo exports, game libraries with shared assets.

**Sketch.**
- The sender hashes candidate files of the same size and sends one copy.
- The receiver makes the rest as hard links or reflinks (`--dedup=link|clone|copy`).
- A cross-file delta (the new file as a delta against a similar existing file anywhere in the destination) is the general form. rsync's `--fuzzy` (P2-10) is the narrow form.

**Size.** M for exact copies. L for cross-file deltas.

### F23. Block devices and disk images

**For.** Imaging an SD card, a VM disk or a partition to the NAS, and updating that image cheaply next time.

**Sketch.**
- A device or image is read as one large file.
- Zero blocks are skipped (sparse support exists), and the delta works against the previous image.
- Optional zstd at rest.
- The C++ engine had disk-image writing. Pairs with F6 for versioned images.

**Size.** M.

---

## Choosing

Where the value is, given how this lab uses xs-rs:

| Idea | Value here | Size | Depends on |
|---|---|---|---|
| F1 change journals / F2 destination index | A no-op of a 33M-inode pool in seconds instead of hours. The largest single win for repeated runs. | L / M | — |
| F5 verify and scrub | Trust in the copies that already exist. Cheap, because `-c` does half of it. | M | — |
| F17 named jobs and history | Turns one-off commands into a backup system. | M | P1-15 |
| F4 snapshots | Versioned NAS backups for almost nothing. | M | — |
| F18 plan and apply | Safety for `--delete` on big trees. | M | — |
| F9 direct TCP | The Pi's CPU and 10 GbE's ceiling. | M–L | — |
| F3 watch mode | A new way to use it daily. | L | F2 helps |
| F8, F10, F14, F16 | A platform: one server for transfers, mounts and media. | L each | the mount branch's session |
| F6, F7, F15 | New products in their own right. Only with a clear reason to beat restic, borg or Syncthing. | XL | F1, F2 |

A suggested path:

1. **F5, F17 and F18.** Cheap, and they make the existing engine safer and easier to run.
2. **F2, then F1.** No-ops that scale with change, not with size.
3. **F4.**
4. **F10, F9 and F8**, as a shared server and transport layer under the mount, the media source and remote transfers.
5. **F3 and F19.**
6. The XL products only with a concrete reason.

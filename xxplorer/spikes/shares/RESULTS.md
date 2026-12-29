# Share backlog N0 — NFS and SMB backends

Run 2026-12-02 on the owner's machine (`freya`): kernel 7.3.3-cachyos, gvfs 1.62.0, libnfs
7.0.2, Samba 4.25.1. Plan: `docs/share-backlog.md` N0.

## What ran

- **The probe** (`crates/xx-ops/examples/share-probe.rs`) checks one mounted folder against what
  the job engine relies on: `fsync`, `O_EXCL`, chmod, times, inode stability across rename,
  `RENAME_NOREPLACE`, `RENAME_EXCHANGE`, hard links, symlinks, xattrs, `O_TMPFILE`,
  `fallocate`, awkward names, unlink while open. It then runs a real `xx_ops::Job` copy (a
  nested folder, a 3 MiB file, a symlink) and the same copy again, which must refuse. Last, it
  measures one 256 MiB file and 2000 × 4 KiB files. Raw output is in `results/*.tsv`.
- **The fixture** (`fixture.sh`) runs GVfs on a private D-Bus and `XDG_RUNTIME_DIR`:
  - `smb`: a writable guest share on a loopback `smbd` (SMB3, Samba defaults, so no Unix
    extensions, like most NAS and Windows servers);
  - `url`: a real server. NFS used the owner's ZFS export `tank/temp` at
    `nfs://192.168.1.99/mnt/raid6/temp` (kernel `nfsd`), with the owner's approval, in a scratch
    folder that was removed afterwards;
  - `drop-smb`, `drop-nfs`: pause the server (SIGSTOP), then kill it, and time `ls`, `stat`,
    `cp` and `gio info`. The NFS one used `spikes/shares/nfs-server` (a userspace NFSv3 server
    on `nessie-nfsserve`, run on port 111 inside a private user and network namespace),
    because the owner's NFS server can't be paused.
- **The kernel clients** (`kernel.sh`, run by the owner because `mount` needs `sudo`): NFS 4.2
  on the same ZFS export, and CIFS (SMB 3.1.1) on a loopback Samba share.
- **Not yet run:** `mars`, and server-drop tests for the kernel clients (the owner's NFS server
  can't be paused).

## Results

| Check | Local (ZFS home) | GVfs SMB | GVfs NFS (ZFS) | Kernel CIFS | Kernel NFS 4.2 (ZFS) |
|---|---|---|---|---|---|
| `fsync` | 0.3 ms | 14 µs: does nothing | 15 µs: does nothing | 72 µs (SMB2 FLUSH; tmpfs share) | 11–15 ms (COMMIT, ZFS sync) |
| Open an existing file for writing without `O_TRUNC` | ok | ok | **hangs the mount** | ok | ok |
| `O_EXCL` on an existing file | EEXIST | EEXIST | EEXIST | EEXIST | EEXIST |
| chmod | ok | **ENOTSUP** | ok | accepted, ignored (`file_mode`) | ok |
| mtime | ns | whole seconds | whole seconds | 100 ns | ns |
| Inode across rename | stable | stable | stable | stable | stable |
| `RENAME_NOREPLACE` onto an existing name | EEXIST | EEXIST | EEXIST | EEXIST | EEXIST |
| `RENAME_NOREPLACE` onto a new name | ok | ok | ok | ok | **EINVAL** |
| `RENAME_EXCHANGE` | ok | EINVAL | EINVAL | EINVAL | EINVAL |
| Hard link (onto existing: EEXIST) | ok | EPERM | EPERM | ok | ok |
| Symlink | ok | ENOTSUP | **ENOENT, but the link was made** | ENOTSUP (no `mfsymlinks`) | ok |
| User xattr | ok | ENOTSUP | ENOTSUP | ok | ok |
| `O_TMPFILE` | ok | ENOTSUP | ENOTSUP | ok | ENOTSUP |
| `fallocate` | ok | ENOTSUP | ENOTSUP | ok | ok |
| Case-sensitive names | yes | **no** | yes | **no** | yes |
| `:` `?` `\` in names | ok | EINVAL / ENOENT | ok | `\` EINVAL (`mapposix` maps the rest) | ok |
| Trailing dot or space | ok | listed under another name | ok | ok (`mapposix`) | ok |
| Non-UTF-8 name | EILSEQ (`utf8only`) | **ENOSPC** | ok | ENOENT | ok |
| Unlink while open | clean | `.fuse_hidden*` appears | `.fuse_hidden*` appears | clean | `.nfs*` appears |
| `xx-ops` copy job | ok | **fails**: chmod ENOTSUP | **fails**: symlink ENOENT | **fails**: symlink ENOTSUP | **fails**: publish EINVAL |
| Staging after a failed copy | — | left on the share | left on the share | left on the share | left on the share |
| 256 MiB write / read | 5676 / 19939 MiB/s | 1268 / 1181 MiB/s | 1080 / 870 MiB/s | 2370 / 25384 MiB/s (cached) | 1045 / 27537 MiB/s (cached) |
| 2000 small files: create / delete | 0.06 s / 0.07 s | 2.4 s / 0.9 s | 33.6 s / 29.4 s | 0.6 s / 0.4 s | 46.0 s / 22.7 s |
| Mount time | — | 0.05 s | 0.03 s | — | — |

The kernel mounts were `mount -t nfs -o vers=4.2,soft,timeo=100,retrans=2` and `mount -t cifs -o
vers=3.1.1,guest,soft` (defaults otherwise: `nounix,mapposix,symlink=native`), run by the owner
through `kernel.sh` on 2026-12-02. The ZFS small-file rate is the server's: every NFS create is a
synchronous metadata write on `tank` (kernel and GVfs clients alike), where the Samba share sat on
tmpfs.

Both servers ran on this machine, so the throughput is without network latency. On a LAN the
big-file rate is bounded by the link, and the small-file rate falls with every round trip.

**When the server stops answering** (`results/drop-*.tsv`):

| | GVfs SMB | GVfs NFS |
|---|---|---|
| Paused: `ls` | EIO after 20 s | **no return in 657 s**; uninterruptible (D state), SIGTERM ignored; returned only when the server resumed |
| Paused: `stat`, `cp` | EIO after 80 s, 40 s | not measured (the run was resumed by hand) |
| Server killed: `ls` | EIO at once | **blocked 131 s, until `gvfsd-nfs` was killed**, then EIO |
| After kill: `gio info` | "Connection refused" | "not mounted" (after the backend was killed) |

## Findings

1. **The job engine can't copy onto either GVfs share today.** On SMB, `apply_metadata`'s
   `fchmod` gets ENOTSUP and the whole job fails. On NFS, the symlink in the copy gets ENOENT
   (GVfs makes the link on the server, but through GVfs it never becomes visible: `lstat` gives
   ENOENT and `readlink` ENOSYS, even after a fresh listing). Either way, the clean-up step leaves its
   `.xxpart-job-*` staging folder on the share, because `remove_private` starts with `fchmod
   0700`, which SMB refuses. This is N5's work, and it's broader than the
   `RENAME_NOREPLACE` question the backlog started from:
   - a filesystem that keeps no modes (chmod ENOTSUP) copies the data and reports "permissions
     not kept" once per job instead of failing;
   - a filesystem without symlinks fails just that item with a clear message;
   - staging clean-up must not depend on chmod;
   - mtime has one-second granularity on both, so comparisons (conflict details,
     `xx_du::verify`, journal stamps) must allow for it on shares.
2. **`RENAME_NOREPLACE` works through GVfs's FUSE bridge** for both protocols: the target is
   kept and EEXIST returned. gvfsd-fuse checks the target first, so it isn't atomic on the
   server; two clients publishing the same name at the same moment could still race.
   `RENAME_EXCHANGE` and hard links aren't available, so neither can be a fallback.
3. **`fsync` does nothing through GVfs.** `gvfsd-nfs` doesn't import libnfs's fsync, and
   `gvfsd-smb` has no flush. Data reaches the server's cache when the file closes (libnfs sends
   COMMIT on close), but "durable before publish" (plan §6.5) can't be promised on a GVfs share.
4. **GVfs NFS hangs the whole mount when an existing file is opened for writing without
   truncating it** (appending or writing in place). Isolated in one-step processes: create,
   truncate-and-write, and read all work; `O_WRONLY` and `O_APPEND` on an existing file never
   return, and afterwards even `stat` on the mount hangs. This hits every application that saves
   in place through the FUSE path (editors opened from xxplorer), not only xxplorer.
5. **A GVfs NFS call to an unresponsive server never times out**, and the caller sits in
   uninterruptible sleep that SIGTERM doesn't end. Any UI thread that touches such a path is
   frozen. SMB has libsmbclient's 20 s timeout per request.
6. **SMB names follow Windows rules** with Samba's defaults: case-insensitive, `: ? \` refused,
   trailing dots and spaces mangled, and a non-UTF-8 name fails with a misleading ENOSPC. The
   job engine's conflict check and rename must expect case-only clashes and translate these
   errors ("This name can't be used on the share").
7. **Small files are slow over GVfs NFS** (60 creates/s on loopback, against 833/s on GVfs SMB),
   because each create costs several round trips through FUSE, GVfs and libnfs.
8. **Unlinking an open file leaves `.fuse_hidden*` entries** that GVfs shows in listings until
   the file closes; xxplorer should hide them like other temporary names.
9. **Mounting details:**
   - Secure NFS exports (without `insecure`) work, because Arch ships `gvfsd-nfs` with
     `cap_net_bind_service`, which gives it a privileged source port.
   - That capability puts GLib in secure mode, so the backend only finds the session bus at
     `$XDG_RUNTIME_DIR/bus`. The fixture's private bus listens there.
   - `nfs://host/mnt/raid6/temp` mounted the export `/mnt/raid6` (the parent is exported with
     `crossmnt`), so the FUSE root is `…,prefix=%2Fmnt%2Fraid6`. N7's friendly name has to come
     from the address the user typed, not from the mount.
   - libnfs's default is NFSv3, and GVfs sets no version: no NFSv4, no Kerberos.
10. **nfsserve 0.10 and 0.11 don't implement COMMIT.** GVfs waits forever on the first close
    after a write. The test server uses the `nessie-nfsserve` fork, which does. That server
    also hangs on in-place opens (finding 4), which matches the real `nfsd`, so the hang is on
    the client side.

11. **The kernel NFS client refuses `RENAME_NOREPLACE` onto a new name with EINVAL** (the VFS
    answers EEXIST itself when the target exists, then NFS rejects the flag). That is what
    fails the copy on kernel NFS: the engine's publish step. Hard links work there and are
    atomic on the server (`link` onto an existing name gives EEXIST), so files can publish as
    `link(staged, final)` then `unlink(staged)`. Directories can claim the final name with
    `mkdir` (atomic, EEXIST if taken) and then `rename` the staged folder over that empty
    claim. Kernel CIFS accepts `RENAME_NOREPLACE`.
12. **Kernel NFS is otherwise the most POSIX of the four**: real `fsync` (COMMIT), nanosecond
    times, symlinks, xattrs, hard links, case-sensitive and byte-exact names. `soft,timeo=100`
    should turn a dead server into EIO after `timeo × retrans`; not measured yet.
13. **Kernel CIFS without Unix extensions** keeps no modes (chmod succeeds and is ignored), has
    no symlinks unless mounted with `mfsymlinks` (the Minshall–French format macOS uses), and
    is case-insensitive. Everything else passes, and it is 4–5× faster than GVfs SMB on small
    files.
14. Silly-renamed `.nfs*` files (kernel NFS) join `.fuse_hidden*` as names to hide.

## Decision (recorded in plan §11)

- **NFS:** the kernel client, mounted through a small polkit helper moved forward from M8 and
  limited to mounting shares (N16's allow-list), with `vers=4.2` falling back to 3 and
  `soft,timeo=…`. Before it takes writes, N5 adds the link-and-unlink publish for files and the
  claimed-`mkdir` publish for folders where `RENAME_NOREPLACE` gives EINVAL. Without the
  helper, NFS mounts through GVfs **read-only** and the server bar says so. GVfs NFS can't be
  written through safely: in-place opens hang (4), calls to a dead server hang without a
  timeout (5), and `fsync` does nothing (3).
- **SMB:** GVfs stays the default while there is no helper. It needs no root, handles sign-in,
  fails within about 20 s, and passes `RENAME_NOREPLACE`. N5 makes the engine work without
  chmod, symlinks or a real `fsync` there. Once the helper exists, kernel CIFS with `mfsymlinks`
  becomes the default (faster, real flush, hard links, xattrs), with GVfs as the fallback.
- **Either way:**
  - Nothing on the UI thread touches a network path. Listing, `stat` for the sidebar,
    thumbnails and Properties go through workers with a deadline, and a worker stuck in D state
    is abandoned, not joined.
  - xxplorer hides `.fuse_hidden*` and `.nfs*`.

## After N5 (2026-12-02)

The job engine now publishes without `RENAME_NOREPLACE` (hard link, or a journaled claim) and
overwrites without `RENAME_EXCHANGE` (the old item moves into the stage). It also copies to
destinations that keep no modes, and fails just the link item where links can't be made. The
probe now copies the link as an item of its own. Rerun:

| | GVfs SMB | GVfs NFS (ZFS) | Kernel CIFS | Kernel NFS 4.2 (ZFS) |
|---|---|---|---|---|
| `xx-ops` copy of a folder tree | ok, "permissions dropped" | ok | ok | **ok** (published by claim) |
| `xx-ops` copy of a symlink | fails: "Links can't be created on this destination" | fails: ENOENT (links are invisible through GVfs NFS) | fails: "Links can't be created…" (no `mfsymlinks`) | **ok** (published by hard link) |
| Copying again | conflict, nothing overwritten | conflict, nothing overwritten | conflict, nothing overwritten | conflict, nothing overwritten |

The kernel runs are the owner's `kernel.sh` rerun (`results/kernel-*-n5.tsv`). On kernel NFS,
where `RENAME_NOREPLACE` onto a new name still gives EINVAL, both items published and left no
stage. A failed link item keeps its stage for Retry, as any failed item does.

Kernel CIFS accepts chmod and ignores it (`file_mode=0755`). `set_mode` now reads the mode
back after every chmod (one `fstat` on an open descriptor) and reports "permissions not kept"
there too. This is unit-tested with an injected quirk; kernel CIFS itself wasn't rerun.
A GVfs destination is found through `/proc/self/mountinfo` (`fuse.gvfsd-fuse` for the
folder's device) and journaled as `cached_writes`: the GVfs SMB rerun reports
`permissions dropped=true, cached writes=true`.

## Still open

- Kernel clients against a server that stops answering (needs a server that may be paused:
  the loopback Samba for CIFS, and a disposable NFS server or VM for NFS).
- `mars`: both protocols on a real NAS over the LAN, for latency and the small-file rate.
- Upstream: GVfs issues for findings 4 and the symlink ENOENT in 1 (needs the owner's OK to
  post).

## Windows client probe (WIN-N04)

The Windows Share job runs `share-probe` on an empty directory of the local Windows SMB
server and again through the authenticated Samba fixture. The probe's second argument must
be a local scratch directory on a filesystem that stores named streams. It creates and prints
an owned fixture path under each supplied directory. The TSV reports are uploaded as
`xxplorer-windows-share-probes`.

The probe fails if a native no-replace rename overwrites anything, a stopped copy publishes
before the journal is reopened, a conflict overwrites its destination, or a move back leaves
data or staging behind. It checks the mark of the web and requires a dropped-metadata report
when the destination cannot store it. It reports the server's case policy, file identity,
hard-link support, namespace flush status and transfer timings separately. An unconfirmed
namespace flush is a result to record on SMB.

The Windows 11 Pro smoke run copied and moved between two local NTFS volumes. It
passed recovery, no-replace, stream preservation and source retirement. The probe
also refused a nonempty destination and rejected a local destination in remote-only
mode before creating a fixture.

On 2026-12-28, Windows 11 Pro connected to Samba 4.23.6 on Ubuntu 26.04 under WSL 2.
The private share required SMB signing and enabled `streams_xattr`. The remote-only
probe verified journal recovery, no-replace rename and copy, hard-link collision
handling, stable file identity across rename, and source retirement on a move back.
Samba advertised NTFS with 1024-byte allocation units. The copy preserved
`Zone.Identifier` byte for byte and reported dropped attributes. The independent
`smb_volume_cannot_confirm_durability` test passed: the copy completed and both the
namespace check and the copy outcome reported unconfirmed durability. The Windows
SMB server was checked in the 2026-12-29 Windows Shares job. Both the Windows and
Samba probes passed close and reopen, no-replace create and rename, stable file
identity, hard-link collision handling, interrupted-copy recovery, and a verified
move back. Both reported unconfirmed namespace durability. Windows SMB preserved
Mark of the Web byte for byte. The Samba CI share did not store the mark and the
copy reported the loss. The job uploaded both TSV reports. [Windows Shares
job](https://github.com/s4njee/xcaliburv2/actions/runs/52513015456/job/162463237478)

The same Samba service also exported a separate 96 MiB test filesystem with strict
allocation. `a_cross_volume_move_refuses_before_staging_when_clusters_do_not_fit`
passed against it. The source bytes totaled the caller's reported free bytes, but
their allocations required one more cluster. The job refused before staging,
kept both source files, and completed from the same journal after space was freed.

On 2026-12-29, the expanded test also passed from Windows 11 Pro against a private
96 MiB Samba share with strict allocation and named streams enabled. After the job
recorded the first staged file as ready, the test removed it and filled the share
again. Reopening the journal reported insufficient space before starting another
write. Both sources remained intact. After freeing space, the same journal finished
the move and both named streams matched their original contents.

In the server-stop test, a newly populated source folder first returned an older
write time to Windows. After reconnect, the same ID returned newer write and
change times, and the job refused to resume the copy. Setting and reading back
the test folder's write time after populating it made the full test pass for
copies and moves both to and from the share. Each job stopped on disconnect,
refused a retry while the server was down, and recovered after reconnect. The
test verified every destination file's bytes and checked for leftover staging.

### Windows frame cadence during an SMB outage (WIN-L03)

On an interactive Windows desktop, set `XXPLORER_TEST_DROP` to `folder;stop;start`
for a writable share on a disposable server. The `stop` and `start` commands
must complete after the server stops and starts listening, respectively. Run:

```powershell
cargo test --locked -p xxplorer --features test-socket --test windows_start -- frames_continue_while_the_smb_server_is_down --ignored --exact --nocapture
```

The probe forces draws of the actual xxplorer window and times consecutive GPUI
frame callbacks. It compares three seconds before the stop command with the stop
and at least four further seconds of outage. It checks that a new file cannot be created
while the server is down, and that the file created after restart appears in
the window. Keep its focus state steady during both measurement phases. The
probe requires a frame gap of at most 250 ms in either phase and an outage p95
of at most twice the baseline p95 or 70 ms, whichever is greater.

On 2026-12-29, Windows 11 Pro ran the probe twice against a private Samba 4.23.6
server in Ubuntu WSL 2. The window stayed active. In both runs the first
post-restart file appeared in the window without a manual refresh.

| Run | Baseline p95 | Baseline maximum | Outage p95 | Outage maximum |
|---|---:|---:|---:|---:|
| 1 | 17.49 ms | 19.59 ms | 17.42 ms | 20.45 ms |
| 2 | 17.26 ms | 19.14 ms | 17.44 ms | 21.54 ms |

The `xx-watch` integration tests used the same server. The native watch reported
loss when the server stopped, a rescan after it returned, and the next change.
With Samba configured with `change notify = no`, a file created on the share
triggered a polling rescan, with no repeated rescan over the next 25 seconds.
The job's source-proof comparison was kept intact.

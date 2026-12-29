# plan-imager.md — Disk Imager: write images to USB drives, in xxplorer and on its own

A disk imager in the spirit of balenaEtcher, Fedora Media Writer and KDE's ISO Image Writer:
pick a Linux ISO (or a raw or compressed disk image), pick a USB drive, and write it, then
check what was written. Like Disk Usage (`plan-ncdu.md`) it is its own module and ships two
ways:

1. **Inside xxplorer.**
   - **"Flash to ▸"** on `.iso` and `.img` files (and compressed images) lists the USB drives
     that can take them.
   - **My Computer's drive cards**: a USB drive's card has "Flash image…", and an image dropped
     on the card starts the same flow.
   - Both open the **Flash** view as a tab, the way "Analyze disk usage" opens a Disk Usage tab.
2. **A standalone app, `xximg`** ("Disk Imager"), with its own window, desktop entry and app id,
   for when you only want to make a boot stick.

**Data safety comes first.** This is the one feature in xxplorer that erases a whole drive on
purpose. Every rule in §4 exists to make writing to the wrong disk impossible, not just
unlikely.

This file follows `plan.md`'s rules (AGENTS.md):
- Only `xx-ui` and `xxplorer` depend on GPUI or mkit.
- Everything else is headless and tested, with fault-injection tests for the write path.
- Chrome colours come from the mkit theme; the view is drawn to a mockup in `design/` first.
- Filenames are bytes.

Decisions go in `plan.md` §11, and spike results in `spikes/<name>/RESULTS.md`.

---

## 0. Map

| Section | What it covers |
|---|---|
| §1 | Goal, users and non-goals |
| §2 | Module layout and crate rules |
| §3 | Images: formats, sizes, checks |
| §4 | **Targets and safety**: which drives can be written, and the guards around a write |
| §5 | The write engine: open, write, sync, verify, cancel |
| §6 | Privileges: udisks2 and polkit, no root helper |
| §7 | The Flash view and its flow |
| §8 | Integration: Flash to ▸, My Computer, the sidebar, jobs |
| §9 | The standalone app, `xximg` |
| §10 | Settings |
| §11 | Performance budgets |
| §12 | Testing |
| §13 | Milestones I0–I5 (**current: a run of I2 and I3 on a Linux desktop**; I0 and I1 done 2026-12-03, I2 and I3 built 2026-12-23) |
| §14 | Open questions |

---

## 1. Goal

- **The job:** "I downloaded `debian-13.2.0-amd64-netinst.iso`; put it on that USB stick so it
  boots." Two choices and one confirmation, from the file or from the drive.
- **The guarantees:**
  - It can only ever write to a removable drive the user named, which isn't holding the running
    system (§4).
  - When it says "Done", the bytes on the stick match the image, read back from the stick
    itself (§5.4).
  - It never needs root and never runs a shell command; privileges come from udisks2 and
    polkit, as Dolphin's mount and unmount already do (§6).
- **Who it's for:** the owner, who keeps Linux ISOs (and Raspberry Pi images) and writes them to
  USB sticks and SD cards. Typical image 600 MB–6 GB; typical stick USB 3, 30–200 MB/s.
- **Non-goals for v1:**
  - **Windows installers.** A Windows ISO isn't a hybrid image; written byte for byte it won't
    boot. v1 detects one and says so (§3.3) instead of half-working. A WoeUSB-style path
    (partition, format, copy files) is a later milestone, if ever.
  - **Writing to internal disks.** Never offered, not even behind a setting (§4.1).
  - **Several sticks at once.** One target per write in v1; the engine allows more later.
  - **Reading a drive back into an image** ("Create image from drive"). Built after v1
    (§13, I5).
  - **Ventoy-style multi-ISO sticks**, persistence partitions, partitioning or formatting.
    Formatting a stick back to a plain FAT32/exFAT drive is Format… (built 2026-12-03, plan §11).

## 2. Module layout

```
crates/
  xx-image/              NEW, headless: image detection (format, size, hybrid/bootable,
                         Windows ISO), streaming decompression (xz, gz, zst, bz2, zip with one
                         image), checksums (SHA-256, sidecar SUMS files), the write engine over
                         any `Write + Seek` sink, read-back verify, and target eligibility rules
                         over a udisks snapshot. No GPUI. Fully unit-tested, fault-injected.
  xx-sys/src/udisks.rs   EXTENDED: Block.OpenDevice (fd passing), unmount every filesystem on
                         a drive, Rescan, PowerOff; a drive's identity (serial, WWN, size)
  xx-ui/src/imager/      NEW UI module, self-contained:
    mod.rs               FlashView entity: source, target, state machine, progress
    source.rs            the image card: name, size, kind, checks
    target.rs            the drive picker: eligible drives only, live with hotplug
    confirm.rs           the erase confirmation (§4.3)
    progress.rs          write and verify progress, speed, time left, cancel
  xxplorer/src/bin/xximg.rs   NEW standalone binary (§9)
```

**Why the split:**
- Everything that decides *what* to write and *where* is plain logic over data (an image's
  bytes, a udisks snapshot). Headless, it is tested exhaustively, including every refusal.
- The write engine writes to a `Write + Seek` sink. In tests that's a file or a fault-injecting
  wrapper; in the app it's the fd udisks2 hands over. The same code runs in both.
- `xx-ui/src/imager/` touches the rest of xx-ui only through: a tab holding an optional
  `FlashView` (as a Disk Usage tab holds an optional `DiskUsageView`, plan §11 2026-12-02),
  the "Flash to" action, the theme palette, and `crate::operations` for the job.

**Dependencies:**
- `xx-image`: `xx-core` (byte paths, `format_size`), `sha2`, and decoders: `xz2` (liblzma, the
  system's), `flate2`, `zstd`, `bzip2`, `zip` (store/deflate entries only). Each is a crates.io
  crate already common in the ecosystem; pick exact versions in I1.
- It does not depend on `xx-sys`: the eligibility rules take a plain snapshot struct, which
  `xx-sys` fills.

## 3. Images

### 3.1 Formats

| Kind | Extensions | Written as |
|---|---|---|
| ISO 9660 | `.iso` | raw bytes |
| Raw disk image | `.img`, `.raw`, `.bin`, `.dd` | raw bytes |
| Compressed raw | `.img.xz`, `.iso.xz`, `.xz`, `.gz`, `.zst`, `.bz2` | decompressed while writing |
| Zip with one image | `.zip` (Raspberry Pi images) | its single `.img`/`.iso` entry, decompressed |

- Detection is by content first (magic bytes: xz `FD 37 7A 58 5A 00`, gzip `1F 8B`, zstd
  `28 B5 2F FD`, bzip2 `BZh`, zip `PK 03 04`, ISO `CD001` at 0x8001), extension second.
- **Flash to ▸** appears for these kinds only. A zip with anything other than exactly one image
  inside is refused with the reason ("This zip holds 3 files; Flash needs one image").

### 3.2 Size

- Raw: the file's size.
- xz: the stream index gives the exact uncompressed size; read it before writing.
- zstd: the frame header's content size when present.
- gzip and bzip2: unknown up front (gzip's ISIZE is only the size mod 4 GiB). There is no
  extra decompressing pass to find it. Instead:
  - progress follows the compressed bytes read;
  - the confirmation says "size unknown until written";
  - if the image turns out larger than the drive, the write stops with that error and the
    drive is marked incomplete (§5.5).
- zip: the entry's uncompressed size from the central directory.

### 3.3 What the image is

Shown on the source card, from the first few megabytes:
- **Bootable hybrid image:** an MBR boot signature (`55 AA` at 510) or a GPT header at LBA 1 on
  top of an ISO — what Linux distributions ship. "Boots from USB".
- **Plain ISO (not hybrid):** no partition table. Warn: "This ISO isn't made for USB sticks; it
  may not boot." Writing is still allowed.
- **Windows installer:** UDF with `sources/install.wim` or `install.esd`, or the "ESD-ISO"
  volume names. Refuse with an explanation and a link to a later milestone's note: "Windows ISOs
  need their files copied onto a formatted stick, not written byte for byte. xxplorer can't make
  Windows sticks yet." (Decision for §11: refuse, don't half-write.)
- **Raw disk image:** the partition table it holds, if any (GPT or MBR, partition count).
- Volume label (ISO's primary volume descriptor) shown as a subtitle, e.g. "Debian 13.2.0 amd64 n".

### 3.4 Checksums

- **Sidecar sums:** when `SHA256SUMS`, `sha256sum.txt`, `*.sha256` or `*.CHECKSUM` (Fedora) sits
  next to the image and names it, the source card offers "Check against SHA256SUMS". The check
  runs in the background before writing (or alongside the first pass, §11) and shows ✓ or a
  red "doesn't match: the download is damaged".
- **Typed sum:** a field on the source card for a SHA-256 pasted from a download page.
- A failed check blocks Flash until the user picks "Write anyway" in a second confirmation.
- **Signed sums** (I5, built 2026-12-24): where `gpgv` is installed, a signature beside the sums file
  (`.sign`, `.gpg`, `.asc`, `.sig`) or in it (Fedora) is checked with the user's keys and those
  that Ubuntu and Debian install. The card adds who signed it, or that the key isn't known. A wrong
  signature needs "Write anyway", like a wrong sum. Keys are never fetched.

## 4. Targets and safety

### 4.1 Which drives can be written

From the udisks2 snapshot `xx-sys` already reads (blocks and drives), a drive is **eligible**
when all of these hold:

1. It is a whole-disk block device (`Block` with no `Partition` interface, not a loop, dm or md
   device), with a `Drive` object.
2. The drive is removable: `Removable` or `MediaRemovable`, or its `ConnectionBus` is `usb`,
   `sdio` or `mmc`. (A USB SSD counts; an internal NVMe never does.)
3. It isn't a system disk: no block on it has `HintSystem`, and none of its filesystems is
   mounted at `/`, `/boot`, `/boot/efi`, `/home`, `/usr`, `/var` or as swap. The check covers
   LUKS containers and LVM PVs on it (their cleartext/children count as its own).
4. It isn't the drive the image is read from (same `Drive` object path as the image file's
   filesystem).
5. It has media (`Size > 0`), and is at least as large as the image (when the size is known).

Everything else is never listed, not even greyed, so it can't be picked by accident. A
`--list-targets` CLI flag (§9) prints every drive with the rule that excluded it, for when a
stick doesn't show up.

**Testing only:** `XXPLORER_IMAGER_ALLOW_LOOP=1` also lists loop devices whose backing file is
under `$XDG_RUNTIME_DIR` (the e2e harness's private dir). It is read once at startup, never
from config, and the binary logs a warning when it's set. On a Mac its value is a folder, and
only disk images whose files are in that folder are listed. Windows does the same.

### 4.2 Identity

A target is held as `(drive object path, serial, WWN, size)`, not as `/dev/sdX`. Right before
the device is opened, the identity is read again; if anything changed (the stick was swapped,
re-enumerated as another node, or resized), the write stops before a single byte is written.

### 4.3 Confirmation

One dialog, always shown, never skippable ("Don't ask again" isn't offered here, unlike S8):

> **Erase "SanDisk Ultra"?**
> Everything on this drive (32 GB) will be lost, and debian-13.2.0-amd64-netinst.iso will be
> written to it. This can't be undone.
> Photos · 28 GB · 61% used
> [Cancel] [Erase and write]

(The board has the size and the image in the title. A real ISO's name doesn't fit there.)

- It names the drive by vendor and model, its size, and **every partition's label and used
  space**, because "Photos" is what makes a person stop if they picked the wrong stick.
- "Erase and write" is the destructive variant, and isn't the default button: Enter cancels.
- If the drive is mounted, the dialog says it will be unmounted first.

### 4.4 Before the first byte

In order, each failure stopping the write with nothing written:
1. Re-check eligibility and identity (§4.1–4.2) against a fresh snapshot.
2. Unmount every filesystem on the drive and lock its LUKS containers (udisks2, as Eject already
   does). If one is busy, say which programs hold it (the existing `busy_processes`) and stop.
3. Open the whole-disk block device through udisks2 (§6) with `O_EXCL`, so nothing else can
   open it for writing meanwhile.
4. Check the opened fd's device number matches the identity's block (`fstat` → `st_rdev`).

## 5. The write engine (`xx-image`)

### 5.1 Pipeline

```
image file ─► decoder (none | xz | gz | zst | bz2 | zip entry) ─► 4 MiB buffers ─► device fd
                                     └─► SHA-256 of the written stream
```
- A reader thread decodes into a bounded queue of aligned buffers; the writer thread writes
  them. Decoding never stalls the writer on a fast stick, and vice versa.
- Buffers are 4 MiB, aligned to 4 KiB for `O_DIRECT` (§5.2). The final short buffer is padded
  only if `O_DIRECT` needs it, and then only up to the device's logical block size, with zeros;
  the hash covers the image bytes, not the padding.

### 5.2 Honest progress

The kernel's page cache can make a naive `dd` look done at 100 % and then sit in `sync`.
Spike I0 (`spikes/imager/RESULTS.md`) settled it:
- **`O_DIRECT` with 16 MiB aligned buffers** is the default (`direct_io = auto`): honest by
  construction and the fastest of the four methods tried (by ~5 %).
- If `O_DIRECT` is refused (`EINVAL`), fall back to buffered writes with `fdatasync` every
  64 MiB, which was as honest and nearly as fast.

The speed shown is a 5-second moving average. "Time left" uses the last 20 s, not the average
since the start: a stick's cache makes its first ~200 MiB 4–6× faster than the rest (spike I0),
so an overall average would promise far too little time early on. It appears after 10 s.

### 5.3 Finishing the write

`fsync` the device, then ask udisks2 to `Rescan` it so the kernel rereads the new partition
table. Only then is the write step done.

### 5.4 Verify

On by default (§10). The device is read back for exactly the image's length (`O_DIRECT`, so
the page cache can't answer for it) and hashed; the result must equal the hash of the stream
written. A mismatch is reported as "The drive returned different data at 1.2 GB: the stick may
be failing or counterfeit", with the offset of the first bad 4 MiB block (found by comparing
per-block hashes kept during the write).

### 5.5 Cancel, errors, removal

- **Cancel** stops after the current buffer, `fsync`s, and leaves the drive marked
  *incomplete*: the view says "This drive was only partly written and won't work until it's
  written again or formatted." No attempt is made to restore what was there.
- **Write errors** (`EIO`, `ENOSPC`, `ENODEV` when the stick is pulled) stop the job with the
  offset and the system's words. The engine never retries a failed block silently.
- **Removal mid-write** is `ENODEV`/`EIO`; the drive disappears from the snapshot, and the view
  shows the error rather than a generic failure.
- Every path out of the engine (done, cancelled, failed) closes the fd, so the drive isn't left
  open.

### 5.6 After

- A desktop notification ("debian-13.2.0 is on SanDisk Ultra · verified") with "Eject"; with
  `eject_after = true` (§10) the drive is powered off automatically after a verified write.
- The job appears in Plasma's jobs tray like copies do (`xx-sys::jobview`), with cancel.

## 6. Privileges: udisks2 and polkit

- **No root helper, no `pkexec`, no shell.** The device is opened with udisks2's
  `org.freedesktop.UDisks2.Block.OpenDevice(mode "w", options {flags: O_EXCL[|O_DIRECT]})`,
  which returns an fd over D-Bus (zbus supports `OwnedFd` in replies).
- On this machine the polkit action `org.freedesktop.udisks2.open-device` is `auth_admin_keep`
  for the active session: the first write asks for the owner's password in Plasma's own polkit
  dialog. Spike I0 confirmed it: one prompt, then every later open from the same process came
  back in 0.02 s; closing the dialog gives `NotAuthorized` at once. `fstat(fd).st_rdev` matches
  the block's `DeviceNumber`, so §4.4 step 4 holds. The view says
  "Your password is asked for once, by the system" before Flash, so the prompt isn't a surprise.
- The password never passes through xxplorer: polkit's agent asks and udisksd decides.
- Unmount, Rescan and PowerOff use their own udisks2 calls, as Eject does today
  (`modify-device` and `power-off-drive` are `yes` for the active session).
- If polkit refuses, or no agent is running, the view says so ("The system didn't allow writing
  to the drive") and nothing is written.

## 7. The Flash view

### 7.1 Flow

Three cards in a row, Etcher-style, each filled in by the step before:

1. **Image**: name, size, kind (§3.3), volume label, checksum state; "Choose…" (a path prompt
   like Add folder…, with recent images listed: ISOs in Downloads, newest first).
2. **Drive**: the eligible drives (§4.1) as rows (vendor and model, size, connection, current
   partitions); live as sticks are plugged and pulled. None: "Plug in a USB drive".
3. **Flash**: the primary button, enabled when both are set and the checks pass.

Then the view becomes a progress page: one bar for writing, then one for verifying, speed and
time left, Cancel; at the end a result card (✓ verified, or the error) with Eject and "Flash
another".

### 7.2 Design

Mockup first, on the design canvas next to My Computer and the Gallery (Blackbird look, as the
other new screens), then copied into `design/Flash.dc.html`. Drawn and agreed 2026-12-03 as
`design/Flash.dc.html` (playable through every state) and `design/FlashTo.dc.html` (the
item menu's submenu):
- the three-card picker with a hybrid ISO and a 32 GB stick;
- the confirmation (§4.3);
- writing at 61 % with speed and time left;
- the verified result, and a verify mismatch.

## 8. Integration with xxplorer

- **Flash to ▸** in the item menu of an image file (§3.1), single selection: a submenu listing
  eligible drives ("SanDisk Ultra · 32 GB"), then "Choose drive…". Picking a drive opens the
  Flash view with both set and goes straight to the confirmation. No eligible drive: the
  submenu holds one disabled line, "No USB drive plugged in".
- **My Computer:** a USB drive's card gets "Flash image…" (opens the view with the drive set),
  and accepts an image file dropped on it (the view with both set, then the confirmation).
- **Sidebar Devices:** a USB drive's menu gets "Flash image…".
- **The Flash view is a tab**, built like a Disk Usage tab: a `Tab` with an optional
  `FlashView` over a hidden file pane. No split, no folder history of its own; title
  "Flash — SanDisk Ultra".
- **D-Bus `Locations`:** the tab publishes `flash\t<image>\t<drive>\t<state>\t<bytes>`, with
  state `idle`, `confirm`, `writing`, `verifying`, `done`, `failed` or `cancelled`, so e2e
  scripts can wait on it.
- **Session:** a Flash tab isn't restored; a write in progress is never resumed.

## 9. The standalone app, `xximg`

- **Binary:** `crates/xxplorer/src/bin/xximg.rs`, like `xxdu`: a window holding just the Flash
  view.
- **Identity:** app id `dev.xxplorer.DiskImager`, its own `.desktop` ("Disk Imager", System
  category) with `MimeType=application/x-cd-image;application/x-raw-disk-image;
  application/x-xz-compressed-raw-disk-image;` so "Open with" offers it; single-instance name
  `dev.xxplorer.DiskImager`.
- **CLI:**
  ```
  xximg [IMAGE]                  open with the image chosen
  xximg --list-targets           print every drive and why it is or isn't eligible (§4.1)
  ```
  No headless write mode in v1: writing always goes through the confirmation.
- `install-local.sh` installs it with the other two apps.

## 10. Settings

A `[imager]` table in `config.toml` and a "Flash" row in Settings ▸ General:

| Key | Default | Values |
|---|---|---|
| `verify` | `true` | bool: read back and compare after writing |
| `eject_after` | `false` | bool: power off the drive after a verified write |
| `check_sums` | `true` | bool: offer the sidecar checksum check automatically |
| `direct_io` (not built) | `"auto"` | `auto`, `on`, `off` (§5.2; `auto` from spike I0) |

## 11. Performance budgets

| Metric | Budget |
|---|---|
| Write throughput, raw ISO to a USB stick | ≥ 95 % of the best method in spike I0 on the same stick (the stick sets the speed: 10.8 MiB/s sustained on the test Kingston) |
| Write throughput, `.img.xz` | limited by the stick, not by decoding, on the owner's CPU |
| Verify throughput | ≥ 95 % of the stick's sequential read |
| UI | no frame over 8 ms while writing (progress is polled, not pushed per buffer) |
| Memory | under 64 MiB while writing (bounded queue of 8 × 4 MiB buffers) |
| From "Erase and write" to the first byte | under 2 s, password prompt excluded |

## 12. Testing

- **`xx-image` unit tests:**
  - detection of every format in §3.1 and every kind in §3.3, from small fixture images
    generated in the tests (an ISO 9660 header, a hybrid MBR, a GPT, a UDF Windows layout);
  - sizes from xz indexes, zstd frames and zip directories;
  - sidecar checksum files in each common shape, including Fedora's `CHECKSUM`;
  - the eligibility rules over snapshot fixtures: every rule in §4.1 refusing on its own (a
    system disk, a stick holding `/boot`, LUKS on a stick, the image's own drive, too small);
  - identity changes between pick and open (§4.2).
- **Write engine, against files and a fault-injecting sink:** short writes, `EIO` at an
  offset, `ENODEV` mid-stream, cancel at every stage, a decoder error halfway, a read-back that
  differs in one block (verify names the offset), and that every path closes the sink.
- **udisks2 plumbing:** `OpenDevice` fd passing, unmount-all and Rescan, tested against the
  system bus only in spike I0 and in the owner's manual run; unit tests use the existing
  snapshot fixtures.
- **End to end:** `scripts/e2e/imager.sh` on headless labwc with a private session bus, writing
  to a **loop device** made by udisks2 `Loop.Setup` over a file in the run's private dir (the
  only non-removable target allowed, behind `XXPLORER_IMAGER_ALLOW_LOOP`, §4.1). It checks:
  Flash to ▸ lists only the loop target; the confirmation names its partitions; a hybrid ISO
  and an `.img.xz` are written and verified (`cmp` with the decompressed image); cancel leaves
  "incomplete"; a Windows-layout ISO is refused. Making a loop device touches the system's
  udisksd, so this script runs only with the owner's OK and deletes the loop device on exit.
- **Manual, owner only:** one real USB stick, one Linux ISO, boot it on a machine. Recorded in
  `docs/dogfood.md`.

## 13. Milestones

Each milestone ends with a demo and its exit check, as `plan.md` §9 does. **Current: I2.** I0 and
I1 are done, and the mockup from I3 was drawn first and agreed on 2026-12-03 (§7.2).

### I0 — Spikes (2–3 days) — done 2026-12-03

**Outcome:** `spikes/imager/RESULTS.md`. `OpenDevice` with `O_EXCL|O_DIRECT` works through zbus;
one polkit prompt per process; the fd checks out by `st_rdev`. `O_DIRECT` with 16 MiB buffers is
the default, buffered + `fdatasync` the fallback; all four writes verified byte for byte. Still
open: how long the grant lasts across processes.


1. `spikes/imager-udisks`: `OpenDevice` through zbus on the owner's machine with a sacrificial
   USB stick (the owner's OK and stick needed): fd passing, the polkit prompt and how long the
   grant lasts, `O_EXCL`, what `fstat` reports.
2. `spikes/imager-speed`: `O_DIRECT` versus buffered + `sync_file_range` on the same stick, 4 MiB
   and 16 MiB buffers; decide `direct_io = auto` (§5.2) and the budgets in §11.
3. **Exit:** `RESULTS.md` for both; §5.2, §6 and §11 updated; decisions in `plan.md` §11.

### I1 — `xx-image` core (1 week) — done 2026-12-03

**Outcome:** `crates/xx-image` (`detect`, `sums`, `targets`, `engine`), 25 tests, and
`examples/write.rs` (writes any image to a new file and verifies it; with one argument it only
inspects). Decoders are the workspace's own (`lzma-rust2`, `flate2`, `zstd`, `bzip2`, `zip`); a zip
entry is read through a thread that owns the archive. xz decodes on several threads
(`XzReaderMt`): 512 MiB decompressed, written and verified in 2.5 s (202 MiB/s; the
single-threaded reader managed 39 MiB/s, slower than a fast USB 3 stick); gzip 323 MiB/s, zstd
562 MiB/s. Also tried for real: a 64 GB macOS installer stick read through `OpenDevice("r")` at
85 MiB/s into a `zstd -11 --stream-size` archive (62.9 GB → 28.0 GB), which `inspect` reads back as
a GPT disk image of exactly the stick's size, with its `.sha256` found.

Formats, sizes, kinds and checksums (§3); the pipeline, engine and verify over files and the
fault-injecting sink (§5); the eligibility and identity rules over snapshots (§4.1–4.2). Exit:
every test in §12's first two bullets passes; a CLI example writes an `.img.xz` to a file and
verifies it.

### I2 — udisks2 plumbing (3–4 days)

`xx-sys`: `open_device`, unmount-all with busy reporting, `rescan`, `power_off`, drive
identity; `--list-targets`. Exit: the loop-device e2e writes and verifies through udisks2 with
the owner's OK.

**Built 2026-12-23** (`xx_sys::imager::linux`), and tested against the fake udisks2 only: the
order of unmounting, locking and opening, a drive without `O_DIRECT`, a busy one, a closed
password dialog, and a descriptor of another drive. No real udisks2 has opened a drive for it
since spike I0, so on Linux the Flash view stays hidden unless `XXPLORER_IMAGER=1` is set. Once a
loop device and a real stick were written there, `available()` in `xx_sys::imager` goes and it
shows by default. `--list-targets` comes with `xximg` (I4).

### I3 — The Flash view and integration (1–1.5 weeks)

Mockup on the canvas and in `design/`, then the view (§7), the confirmation, progress and
result, Flash to ▸, My Computer's cards and drops, the sidebar menu, the job and notification,
`[imager]` settings. Exit: `scripts/e2e/imager.sh` passes; the owner writes one real ISO.

**Built on the Mac 2026-12-23** (`xx-ui/src/imager/`, `shell/flash.rs`, `xx_sys::imager`), and
run in the app against a disk image: written, read back and compared, paused, cancelled, and
found again from its card with the tab closed. A Flash tab that is duplicated opens an empty
one. Linux has it behind `XXPLORER_IMAGER=1` (I2). Left: `scripts/e2e/imager.sh`, `direct_io`
(Linux only), and a real ISO on a real stick, where the system asks for the administrator's
password.

### I4 — `xximg` (2–3 days)

The standalone binary, desktop file and MIME types, `install-local.sh`. Exit: "Open with ▸ Disk
Imager" on an ISO in Dolphin and in xxplorer opens it with the image set.

**Built on the Mac 2026-12-23** (`xximg.rs`, `xx-ui/src/imager/standalone.rs`), and run there
against an attached disk image: opened with an ISO named, written, verified and compared, and
closed in the middle of a write. Differences from the plan:

- The desktop file is installed only by `XXPLORER_IMAGER=1 scripts/install-local.sh`, as Linux
  shows no Flash view without it (I2). The program is always installed, for `--list-targets`.
- Closing the window during a write asks first, and waits until the drive is let go: there is no
  other window for the write to go on in.
- On a Mac it comes in the bundle and with Install Command-Line Tools…, not as a second app.

Left: "Open with" on a Linux desktop.

### Windows (WIN-I00, WIN-I02)

**Built 2026-12-29** (`xx_sys::imager::windows`, `xx_winapi::raw_disk`, `xx_winapi::elevated`) and
run on GitHub's Windows machine with disk images as drives
([results](spikes/win-imager/RESULTS.md)). As on Linux it is off without `XXPLORER_IMAGER=1`, until
someone has written a real stick with it.

### I5 — Later

A Windows installer path, only if a safe design exists.
Formatting a stick back shipped as Format….

**Several drives at once** (built 2026-12-24): while one is written, "Flash another drive" opens a
second Flash tab with the same image. Each drive keeps its own question, naming what is on it, its
own job and its own result; there is no single button that erases several drives.

**Create Image…** (built 2026-12-24) is in a removable drive's menu, for the drives an image may be
written to (§4.1). It asks where, then saves the whole drive as a job. The drive is unmounted, opened
for reading only, and mounted again at the end. The image can't go on the drive itself, needs the
drive's full size free, and never replaces a file. It gets its name only when it is whole. Empty
stretches become holes, so the image takes about as much space as was ever used. The drive isn't read
a second time to compare.

## 14. Open questions

1. ~~`O_DIRECT` on every stick?~~ Settled by I0: `O_DIRECT`, with the buffered fallback.
2. ~~Does the polkit grant carry to another process?~~ No: a new process is asked again
   (I1's imaging run prompted, 4.1 s to open). One prompt per app process, as §6 expects;
   `xximg` and xxplorer each ask once.
3. Should SD cards in an internal reader (`mmc` bus, not removable per udisks) count? Rule 2 says
   yes by bus; confirm on hardware that has one.
4. Is refusing Windows ISOs (rather than warning) the right call? (§3.3; owner's decision.)
5. Should `eject_after` default to true, as Etcher does? It's off here so the user can look at
   the stick first.

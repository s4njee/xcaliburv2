# Spike MAC-D6: writing an image to a raw disk on a Mac

Run 2026-12-15 over ssh on the MacBook (macOS 26.6.2), with disk images standing in for USB
sticks: no stick was connected, and the Mac's own disks were never opened for writing.

## 1. Opening the device

- A disk image the user attaches gets device nodes the user owns (`brw-r----- sanjee staff
  /dev/disk10`, `crw-r----- … /dev/rdisk10`). `open(O_RDWR)` on it works with no prompt, so the
  test writes through the same code a stick would use.
- A real stick's nodes are `root:operator`. `/usr/libexec/authopen` (setuid root) is the
  supported way in: `authopen -stdoutpipe -o O_RDWR DEVICE` asks for an administrator in the
  system's dialog and passes the open descriptor back as `SCM_RIGHTS` on its stdout, which must
  be a socket. `xx_sys::imager::open` does this when a direct open is refused.
- **Not tried:** authopen itself. Over ssh it can't show its dialog, and the probe that would
  have exercised it was not run. Its first use with a real stick, in a desktop session, is
  still to come: check the dialog appears, that Cancel comes back as "macOS didn't give access
  to the drive", and that the descriptor's device is the stick's.
- `diskutil unmountDisk` first: macOS won't let a mounted disk be written.

## 2. Writing

- `/dev/rdiskN` (raw) is about 4× faster than `/dev/diskN` (buffer cache): 48 MiB of zeros to
  an image in 0.06 s against 0.26 s. The engine writes to the raw device.
- `File::sync_all` fails on a raw device with ENOTTY ("Inappropriate ioctl for device"):
  Rust uses `F_FULLFSYNC`, which only filesystems take. `RawDisk` syncs with plain `fsync`.
- `F_NOCACHE` is set so verify reads the device, not memory.
- Writes are padded to 512 bytes (`Options::align`), the raw device's sector size.

## 3. Result

`imager::tests::writes_an_iso_to_an_image_and_verifies` (ignored; run on the Mac): an ISO made
by `hdiutil makehybrid` is written to a blank 32 MB image's raw device, verified by the engine,
then read back byte for byte. The same run checks the refusals: the internal disk is refused,
and an image outside the test folder is refused as a disk image.

Refusals match Format's (MAC-D5): not removable, the startup disk (any volume under
`/System/Volumes`), Time Machine disks, disk images outside `XXPLORER_IMAGER_ALLOW_LOOP`.

Not built: the Flash view itself, on any platform (plan-imager.md I2 onward).

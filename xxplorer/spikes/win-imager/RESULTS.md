# Spike WIN-I00: writing an image to a whole disk on Windows

Run 2026-12-29 on GitHub's Windows Server 2025 machine, with disk images (VHDX) that the test makes
and attaches standing in for USB sticks. No real drive was opened for writing, on any computer.

## 1. Which disk

- `MSFT_Disk` and `MSFT_Partition` (WMI) say which disks there are, how they are connected, what
  Windows runs or starts from, and which file an attached disk image is. They need no
  administrator. The volumes, their letters and labels come from `FindFirstVolume` and the disk
  extents; a volume without a partition, as on some sticks, counts too.
- A drive is known by Windows' device path, its serial number, its unique ID and its size. All are
  read again right before it is opened.
- Refused: every disk that isn't USB or a card, the one that Windows runs, starts or swaps from,
  pieces of Storage Spaces and of dynamic disks, and disk images outside
  `XXPLORER_IMAGER_ALLOW_LOOP`. If any of the questions fails, no drive is offered.
- The drive that the image is on is refused, also when a letter of `subst` leads to it.

## 2. Opening it

- Each volume is opened, locked (`FSCTL_LOCK_VOLUME`) and only then, once all are locked,
  unmounted. A volume with an open file can't be locked: the drive stays as it was, and the app says
  that another program is using it.
- `\\.\PhysicalDriveN` is opened past the cache and written through, in whole sectors. The locks are
  held until the end, or Windows would refuse to write where a volume is.
- Afterwards the locks go first, then `IOCTL_DISK_UPDATE_PROPERTIES`: Windows finds the new
  partitions and gives them letters by itself.
- Windows takes only one of two disks with the same signature. A copy next to its original stays
  offline until the original is gone.

## 3. An administrator

- The app starts itself (`--hold-drive`) with the verb `runas`, so that Windows asks the user. The
  two talk over a pipe with a random name, which takes one client and none from the network, and the
  app checks that this client is the process it started.
- The second process decides by itself, from its own look at the disks. It duplicates its open
  handles into the app and ends. The app checks the number of the disk that it got.
- A locked volume stays locked when the process that locked it ends, as the handle lives on.

## 4. Results

`xxplorer/tests/windows_imager.rs` and `windows_start.rs`, in the Windows job:

- An NTFS volume was saved to a file (64 MB), written to another drive, read back and compared, and
  its file was there after Windows had mounted the copy.
- Stopped in the middle, the drive could be written again. A drive in use was left alone.
- The system's disk, the machine's second disk and an image outside the folder were refused, by the
  app and by the second process.
- The second process opened a drive, which the app then wrote, read and let go.
- In the app's window: “Flash to” on an image, the drive, the question, and the image was on the
  drive.

## 5. Not tried

- A real stick or card, how fast it is, and pulling it out in the middle.
- Windows' own question. The machine's account is an administrator already, so the second process
  started without one; “No” should give “Windows didn't give access to the drive.”
- A user who has to type another person's password for it. The second process then belongs to that
  account, and should be able to hand the drive over, as an administrator may open any process.

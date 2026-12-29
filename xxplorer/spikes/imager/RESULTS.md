# Spike I0 — writing a USB stick through udisks2 (plan-imager.md §13)

Run 2026-12-03 on the owner's machine (KDE Plasma, Wayland) with the owner's OK, on a stick the
owner gave up for it: **Kingston DataTraveler 3.0, 29.3 GB, serial 000FEAFAAB63BF80F7620101**
(it held Ventoy; it now holds the spike's random data and no partition table). Connected at
USB 3 (5 Gbps). `spike-imager` (`spikes/imager/main.rs`) found it by serial and size through
udisks2, refused anything not removable on USB or with a mounted filesystem, and rechecked
before every open. Raw output: `run-2026-12-03.txt`.

## 1. Opening the drive (I0.1)

- `org.freedesktop.UDisks2.Block.OpenDevice("rw", {flags: O_EXCL[|O_DIRECT]})` works through
  zbus and returns the fd as `zvariant::OwnedFd`. `O_EXCL` and `O_DIRECT` are both accepted in
  `flags`.
- **polkit:** the first call showed Plasma's agent dialog (`open-device` is `auth_admin_keep`);
  with the password typed it returned in 2.8 s. Closing the dialog returns
  `org.freedesktop.UDisks2.Error.NotAuthorized` at once, which the view must show as "The system
  didn't allow writing to the drive" (plan §6).
- **The grant lasts:** the next eight opens **in the same process** returned in 0.02 s with no
  prompt. Whether another process (a second xxplorer window is the same process; `xximg` is
  not) is spared the prompt, and for how long, was not measured (plan §14 question 2 stays
  open).
- **The fd is the drive:** `fstat(fd).st_rdev` = the block's `DeviceNumber` (0x4100). The check
  in plan §4.4 step 4 is cheap and works.
- The process running the spike was in the user's `manager` session (id 1), not the Wayland
  session (id 3); the agent still prompted on the desktop. The app runs in the Wayland session
  anyway.

## 2. Write methods and honest progress (I0.2)

1 GiB of random data, each method followed by an `O_DIRECT` read-back compared byte for byte
(all four: **ok**).

| Method | Write | Progress 100 % at | Really done | Verify |
|---|---|---|---|---|
| `O_DIRECT`, 4 MiB buffers | 10.3 MiB/s | 99.0 s | 99.0 s | 100 MiB/s |
| `O_DIRECT`, 16 MiB buffers | **10.8 MiB/s** | 95.2 s | 95.2 s | 104 MiB/s |
| buffered, `fdatasync` every 64 MiB | 10.5 MiB/s | 97.1 s | 97.1 s | 105 MiB/s |
| buffered, no sync until the end | 10.5 MiB/s | 97.1 s | 97.9 s | 105 MiB/s |

- **The stick, not the method, sets the speed:** every method shows the same shape per 64 MiB:
  30–60 MiB/s for the first ~200 MiB (the stick's cache), then a steady 8–9 MiB/s. Reads run at
  ~100 MiB/s. This model is a slow writer on a fast port.
- **Buffered writes didn't lie much here:** with no sync the progress bar reached 100 % only
  0.8 s early. The kernel throttles dirty pages per device (`dirty_ratio` 10 %, and newer
  kernels cap slow removable devices), so the page cache can't run far ahead of this stick.
  On a faster stick or other kernels it can; `O_DIRECT` makes progress honest by construction.
- **16 MiB buffers beat 4 MiB by ~5 %** under `O_DIRECT`.

## Decisions (folded into plan-imager.md §5.2, §6, §11 and §14)

1. **`direct_io = auto` means `O_DIRECT` with 16 MiB aligned buffers.** If `OpenDevice` or the
   first write refuses `O_DIRECT` (`EINVAL`), fall back to buffered writes with `fdatasync`
   every 64 MiB, which was as honest and as fast here.
2. **Budgets** are relative to the stick, since the stick dominates: writing within 5 % of the
   best of the four methods on the same stick, verify within 5 % of its sequential read. The
   `dd oflag=direct` baseline wasn't run (the device isn't writable without root); `O_DIRECT`
   through the udisks2 fd is the same syscall path.
3. **Time left must use a recent window**, not the average since the start: the first 200 MiB
   run 4–6× faster than the rest, so an average would promise far too little time for the
   first minute. Use the last 20 s.
4. **One prompt per process** is the expectation; the view keeps the fd-opening in the app
   process so a second write soon after doesn't ask again.

## Windows target selection (WIN-I00, 2026-12-29)

Run `xxplorer/spikes/imager/windows-targets.ps1 -CheckRules` in PowerShell 7. It checks target selection against fixtures and then reads the local Windows Storage inventory. The prototype takes no raw handles and performs no disk writes.

Windows 11 Pro returned the operating-system volume on NVMe disk 17 and the boot files on a different NVMe disk, disk 16. The standard-user run refused both with the system-disk reason. It refused the other NVMe disk and the SAS disks as non-removable candidates. Fixtures exercised a Windows disk presented as USB, a separate boot disk, an internal disk, an unknown boot role, a duplicate storage ID, a replaced disk at the same number, and an unchanged identity. This host had no disposable USB or card target. [Windows Storage disk properties](https://learn.microsoft.com/en-us/windows-hardware/drivers/storage/msft-disk)

The elevated trial still has to enumerate all volumes on the selected disk, including volumes mounted in folders, and retain their exclusive locks while dismounting and writing. Failure to acquire a lock is a refusal before writing. The writer must recheck the opened device after elevation, reject a swapped device and any disk backing Windows or its boot files, and verify what it writes. A disk number alone can change. A provider's hardware ID can also be ambiguous, so the trial must exercise removal and replacement with a disposable device. [Windows volume locking](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_lock_volume)

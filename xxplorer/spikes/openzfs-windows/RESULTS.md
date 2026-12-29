# OpenZFS on Windows (WIN-H08)

2026-12-29. XXplorer detects foreign partition types and explains them through
the sidebar. It obtains the layout from Windows and leaves the disk unopened
as a filesystem. A partition type commonly associated with ZFS is a hint.
The shared Solaris type can also describe a non-ZFS partition, and a partition
type cannot establish whether a pool exists, is complete, or can be imported.
[Windows layout query](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-ioctl_disk_get_drive_layout_ex) ·
[Partition type definitions](https://kernel.googlesource.com/pub/scm/utils/util-linux/util-linux/+/master/include/pt-gpt-partnames.h)

## Optional driver review

The Windows port publishes installers separately. Its releases page marked
2.4.4p1 as latest and 2.4.5rc2 as a prerelease at review time. A root dataset
can receive a drive letter, so a pool already made accessible to Windows can
be explored through the ordinary file view. Datasets can also mount below
other datasets. The port documents an installer service that automatically
imports previously cached pools at boot. Installing a driver would therefore
change system behavior outside XXplorer.
[Releases](https://github.com/openzfsonwindows/openzfs/releases) ·
[Drive letters](https://github.com/openzfsonwindows/openzfs/wiki/Driveletters) ·
[Boot import](https://github.com/openzfsonwindows/openzfs/wiki/import)

Keep detection and explanation independent of the port. An import integration
would first need a disposable Windows VM with a verified driver, boot import
controlled by the test, and a known pool backed by disposable media. Check
compatible and unsupported feature sets, a missing member, drive-letter and
folder mounts, successful export, and unchanged bytes after a read-only
inspection. A read-only import still needs compatible features. The driver
and import behavior were reviewed in documentation only. The Windows
workstation had no ZFS stick or driver installed for this spike.
[Pool feature compatibility](https://openzfs.github.io/openzfs-docs/Basic%20Concepts/Pool%20Structure/Feature%20Flags.html)

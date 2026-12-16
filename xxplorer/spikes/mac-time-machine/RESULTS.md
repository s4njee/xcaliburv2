# Spike MAC-D10: Time Machine backups and snapshots

Run 2026-12-15 over ssh on the MacBook (macOS 26.6.2).

## What this Mac has

- No Time Machine destination: `tmutil destinationinfo -X` is an empty dictionary, and
  `tmutil listbackups` says "No machine directory found for host." (exit 1) or, without Full
  Disk Access, "Operation not permitted".
- Local snapshots: only macOS update snapshots (`com.apple.os.update-…`,
  `com.apple.os.update-MSUPrepareUpdate`) on the system volume group; none from Time Machine,
  and `diskutil apfs listSnapshots disk3s5` (the data volume) lists none.

## What was learnt

- An APFS backup (macOS 11 on) is a snapshot that macOS mounts when the backup disk connects.
  `tmutil listbackups` prints each as `…/DATE.backup/DATE.backup`. Inside, one folder per
  backed-up volume by name, so a file's copy is `<backup>/<volume>/<path in the volume>` (for
  the startup disk the volume is the data volume, "Macintosh HD - Data").
- `tmutil restore SRC DST` copies an item back with its metadata. Restoring never overwrites
  here: an item whose place is taken comes back beside it as "name (restored 15 Dec 2026)".
- Mounting a local snapshot (`mount_apfs -s NAME VOLUME DIR`) needs root, and macOS mounts
  them only for its own Time Machine window. Not tried: there are no Time Machine snapshots
  here, and the system's update snapshots were left alone.

## Built

`xx_sys::timemachine`: the backups (read again when volumes change), the same item in each,
and the way back. In xxplorer, an item's menu has **Older Versions** (one entry per backup
that has it, newest first; opens the copy in its folder) when a backup disk is connected, and
an item inside a backup has **Restore from DATE**. Local snapshots are listed in the model
only.

## Not checked

All of it against a real backup disk. The path layout, the dates and `tmutil restore` follow
Apple's documentation and `tmutil`'s usage text; the tests cover the logic only.

# M6 Properties and KDE service menus

2026-11-22, CachyOS, KWin Wayland.

The Properties dialog uses the selected path as its target. Permission and ownership changes
open the literal entry without following symlinks and verify its identity before changing
attributes. Folder-size walks and checksum reads run in the background and cancel when the
dialog closes. Checksums fail if the file changes while it is being read.

Headless tests cover folder sizes and links, exact MD5/SHA-1/SHA-256 digests, refusal of a
changed file during hashing, chmod on a mode-000 file, ownership calls, refusal of stale or
symlink entries, MIME default writes and the desktop-specific cascade, service-menu matches
and user execution permissions, and byte-preserving launcher arguments.

`scripts/e2e/m6-properties.sh` uses a private bus, temporary XDG configuration, and a scratch
file and service action. The mode, default application, and service action results are checked
on disk. The screenshots verify that the dialog and calculated values are visible.

All eight KWin checks passed. Alt+Enter, the item menu, and FileManager1 each opened Properties.
The dialog displayed calculated checksums, changed the scratch file from mode 0644 to 0640,
and changed the temporary MIME default from the first fixture app to the second. The
executable KDE service action copied the selected file, and the test compared its contents.
The recursive permission check removed the selected read bit from both a folder and its child.
Headless recursive tests also verified that other permission bits were preserved, symbolic links
were skipped, and replacement entries were left intact. Recursive changes report partial failures.
Persistent recovery and per-item retry for these changes remain open.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test --workspace`, and the existing private-bus M1 D-Bus check passed.
An earlier workspace test run hit a transient lock error in the M4 torn-journal fixture.
The fixture passed on rerun.

The existing fake udisks2 integration tests cover mount, unlock and eject, including a busy
unmount that prevents power-off. Physical removable media and LUKS remain to be checked.

# M3 split-pane transfer probe

2026-11-22, Plasma Wayland. A private-bus `kioclient --noninteractive copy` test
passed a percent-encoded local file URL for a fixture named `test-\xff.txt` (raw byte FF).
KIO attempted to open the name with a Unicode replacement character and exited 1.
The source remained intact and the destination directory stayed empty.

The split-pane controls instead use the headless `xx-ops` entry point with byte-preserving
local paths. Copy stages an archive copy from GNU coreutils, syncs it, and publishes it
with Linux no-replace rename. Move uses the same no-replace rename on one filesystem.
Unit tests exercise a non-UTF-8 filename, a dangling symlink, a partial write followed
by injected ENOSPC, and a conflicting writer after the copy plan. Cross-filesystem move
needs the journaled copy-and-delete workflow in plan §6.5.

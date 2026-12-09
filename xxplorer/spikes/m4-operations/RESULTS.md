# M4 file operations checkpoint

2026-11-22, CachyOS, KWin Plasma Wayland. M4 remains current in `plan.md`.

| Check | Result |
|---|---|
| Injected ENOSPC, EIO, EACCES, and torn journal tail | Passed. An unfinished copy stays private, a published copy keeps its inode on retry, and a permission failure leaves the other roots runnable. |
| Real SIGKILL during a transfer | Passed on a temporary filesystem. The 3 MiB mixed-file fixture resumed with both the completed root and the completed child of the interrupted directory retaining their inodes. |
| Cross-filesystem move recovery | Passed between the separate tmpfs mounts at `/tmp` and `/dev/shm`. A new occupant of the original path survived recovery. |
| Overwrite and concurrent destination changes | Passed. The old file survives through staging, the published file retains its inode after interruption, and a changed destination can be preserved alongside a Keep both copy. |
| KWin file operations | Split copy, internal Ctrl-drag, folder creation, rename, Trash and Restore were driven through the app and verified through D-Bus and the fixture filesystem. |
| KWin conflict review | A split-pane copy raised two conflicts. Review showed paths, sizes, and modification times. Applying Overwrite to all compatible conflicts replaced both destination files, and both matched their incoming copies. |
| KWin external drag-and-drop | Ctrl-drag copied a file from xxplorer to Dolphin and a different file from Dolphin to xxplorer. The tests compared contents and checked both sources still existed. |
| Clipboard cut with Dolphin | Passed in both directions on an isolated headless labwc Wayland seat. Each paste moved the source, and the fixture compared the contents after each move. |
| Folder merge | Passed. Engine tests merge a copy (nested conflict skipped, existing items kept) and a move (the incoming folder survives while it still holds a skipped item). On KWin, `scripts/e2e/m4-merge.sh` resolved a split-pane folder conflict with Merge and checked every file's contents. |
| Skip all like this | Passed on KWin. Two unreadable files failed with the same error; one "Skip all 2 like this" skipped both, left no `.xxpart-*` stage and finished the journal. |
| Free-space planning | Unit-tested decision rule (sparse files count allocated blocks; reflink copies exempt). Not exercised against a full filesystem. |
| 50 GB mixed copy to USB interrupted by SIGKILL | Pending. No USB block device was attached. |

`cargo test -p xx-ops` runs the fault and process-recovery fixtures in
`crates/xx-ops/tests/recovery.rs`. The ignored helper in that file is launched and killed by the
SIGKILL test.

The app checks use temporary XDG state and data directories and a private D-Bus session.
`scripts/e2e/m4-ops.sh` exercises the KWin entry points through `spikes/dnd/drive.py` and reads
`Locations` on the private bus. `scripts/e2e/m4-clipboard.sh` starts its own private bus and
Wayland compositor for real xxplorer and Dolphin processes.

For the external drag check, open the source fixture in xxplorer and the target fixture in a
second Dolphin process on that same private bus. The tested placements on the 2560×1440 output
at scale 1 were xxplorer at `80 120 900 520` and Dolphin at `1100 120 900 520`. Drag
`outbound.txt` from xxplorer into free space in Dolphin with Ctrl held, then drag a separately
created `from-dolphin.txt` from Dolphin into free space in xxplorer with Ctrl held. Compare the
two pairs of files.

# Usability backlog: making common operations easy

This file collects ideas for the everyday jobs people do with a copy tool, and how xs-rs could
make each one shorter, safer or easier to get right. It sits beside two other backlogs:

- `backlog-features.md` holds large features (journals, servers, mounts, backup stores).
- `backlog-optimize.md` holds speed, CPU and memory work.

Here the question is narrower: **what does a person type today, what goes wrong, and what would
make it obvious?** Most items are small. Several make an existing flag the default, or put a
name on a combination of flags.

## How to read an item

Each item has:

- **Today.** What a person types now, with xs-rs or rsync, and where it goes wrong.
- **Idea.** What xs-rs could do instead.
- **Size.** S (a day or less), M (a few days), L (a week or more).
- **Links.** Related items in the other backlogs, `docs/features.md` or `rs/backlog.md`.

Two rules apply to every idea:

- **rsync compatibility stays.** Anything that changes behaviour is a new flag, a new
  subcommand, or a default that applies only when xs-rs runs under its own name and not as an
  rsync drop-in. A script written for rsync must keep working unchanged.
- **Prefer a plain word to a flag soup.** `xs mirror` is better than `-aHAX --delete --numeric-ids`,
  as long as the long form still works and `--explain` can show what the word means.

## Contents

1. Copying a folder
2. Keeping two folders the same
3. Moving files
4. Backups
5. Removable media: USB sticks, SD cards, cameras and phones
6. Comparing and checking
7. Remote hosts
8. Long transfers
9. When something goes wrong
10. Choosing what to copy
11. Developers' loops
12. Learning the tool
13. Choosing

---

## 1. Copying a folder

### U1. The trailing-slash trap

- **Today.** `xs src dst/` copies the folder `src` into `dst/src`. `xs src/ dst/` copies its
  contents into `dst`. Everyone gets this wrong at least once, and the mistake is only seen after
  the copy, as an extra level of folders, or files spilled into the wrong place.
- **Idea.**
  - When the destination already holds a folder with the source's name, and the source has no
    trailing slash, say so before starting: `dst/src exists; copying into dst/src/src. Use src/
    to copy the contents.` Only when stderr is a terminal, and never under the rsync name.
  - In the final summary, name the top folder written: `Wrote 1,204 files into dst/src/`.
- **Size.** S.

### U2. A summary before a big copy

- **Today.** A copy of a large tree starts at once. The first hint that it is the wrong tree, or
  the wrong destination, is the progress bar's size.
- **Idea.** When stderr is a terminal and the transfer will write more than a threshold (say
  10 GB or 100k files), print one line once the walk has a first estimate: `About 412 GB in
  1.8M files to nas:/tank/media (31 GB free).` No prompt by default. `--confirm` turns it into a
  question.
- **Size.** S–M. The walk already counts; the estimate needs the walk to run ahead of the copy.
- **Links.** U23 (free space), F18 (plan and apply).

### U3. Create the destination's parents

- **Today.** `xs -a src/ host:/backups/2026/laptop/` fails when `/backups/2026` does not exist,
  as rsync does without `--mkpath`. xs-rs does not support `--mkpath` yet.
- **Idea.** Support `--mkpath`. Under its own name, xs-rs could create missing parents by
  default and say so in the summary: `created host:/backups/2026/`.
- **Size.** S.
- **Links.** The difftest cases `a_mkpath` and `a_dest_parent_missing`.

### U4. A final summary in plain words

- **Today.** Without `-v`, a successful copy prints nothing once the progress bar is gone. With
  `-v`, it ends with rsync's `sent … received … bytes/sec` line, which is about the wire, not
  about the files.
- **Idea.** When stderr is a terminal, end with one line about the result:
  `Copied 1,204 files (5.6 GB) in 42 s. 31,880 unchanged. 3 skipped: permission denied (see
  --log-file).` Quiet with `-q`, and absent under the rsync name unless asked for.
- **Size.** S.

---

## 2. Keeping two folders the same

### U5. `xs mirror`

- **Today.** A mirror is `-a --delete`, often with `-H -A -X --numeric-ids` added once someone
  loses hard links or ACLs. People forget `--delete` (the destination grows forever) or add it to
  the wrong direction (the source is emptied).
- **Idea.** `xs mirror SRC/ DST/`: archive mode with hard links, ACLs and xattrs, `--delete`, and
  a deletion guard (U6). The guard refuses if the destination is not empty and shares no files
  with the source, which is how a wrong direction or a wrong path looks.
- **Size.** S for the preset, M with the guard.
- **Links.** F18 (plan and apply).

### U6. A deletion guard by share

- **Today.** `--max-delete=N` caps the count, but a sensible N depends on the tree. A mirror run
  against an unmounted source (an empty mount point) deletes everything.
- **Idea.** `--max-delete=10%`: stop before deleting if more than that share of the destination
  would go. In `xs mirror`, on by default at 50%, with a message that names the cause when the
  source is empty: `source /mnt/disk is empty (not mounted?); refusing to delete 1.8M files`.
- **Size.** S.
- **Links.** F18.

### U7. Deleted files go to a trash folder

- **Today.** `--delete` is permanent. `--backup-dir` is planned (P1-13) but needs a path chosen
  each run.
- **Idea.** `--trash` moves deleted and replaced files into `DST/.xs-trash/2026-12-08T10-04/`,
  keeping their paths. `xs trash list DST` shows the runs, `xs trash restore DST RUN` puts them
  back, and `xs trash empty DST --older-than 30d` clears them.
- **Size.** M.
- **Links.** P1-13 (`--backup-dir`), U17 (undo).

---

## 3. Moving files

### U8. `xs mv`: move with a check

- **Today.** `--remove-source-files` is refused (P1-13). People copy, then `rm -rf` by hand, and
  sometimes delete before the copy finished or after it failed.
- **Idea.** `xs mv SRC/ DST/` copies, verifies each file against the destination (size and a hash
  the sender already computes), and removes a source file only after its destination copy is
  durable (fsync'd). It then removes source folders that became empty. A run that fails part
  way leaves every unverified file in place.
- **Size.** M.
- **Links.** P1-13, F5 (verify).

### U9. Moves and renames inside the destination

- **Today.** Renaming a folder of photos in the source makes the next mirror delete and re-send
  everything under it.
- **Idea.** Detect a moved file by size, mtime and inode in the source, and rename in place on
  the destination instead of re-sending. Start with `--detect-renames` on whole folders, where
  the evidence is strongest.
- **Size.** L.
- **Links.** F2 (destination index), F22 (dedup within a transfer).

---

## 4. Backups

### U10. `xs backup`: dated snapshots with hard links

- **Today.** The classic rsync backup is a script: `--link-dest` pointing at yesterday's folder, a
  dated destination, a `latest` symlink, and a cleanup loop. `--link-dest` is not supported yet
  (P1-13).
- **Idea.** `xs backup SRC/ DST/` writes `DST/2026-12-08T10-04/`, hard-linking unchanged files
  to the previous snapshot, then moves `DST/latest` to it. A snapshot is only marked complete
  (`.xs-complete`) when the run succeeds; an incomplete one is reused as the base for the next
  run instead of being trusted.
- **Size.** M, after `--link-dest`.
- **Links.** P1-13, F4 (filesystem snapshots), F6 (dedup store).

### U11. Pruning old snapshots

- **Idea.** `xs backup prune DST --keep daily=7,weekly=4,monthly=12`. Prints what it would delete
  first, as `-n` does. Works on U10's folders and on ZFS or btrfs snapshots made by F4.
- **Size.** S–M.

### U12. Finding and restoring an old version

- **Today.** Finding yesterday's copy of one file means guessing which snapshot folder holds the
  version you want.
- **Idea.** `xs backup versions DST path/to/file` lists each distinct version with its date and
  size (hard-linked copies collapse to one). `xs backup restore DST path --from 2026-12-01 --to
  ./restored/` copies one back.
- **Size.** S.

### U13. Backups that need no root on the destination

- **Today.** Keeping owners and groups needs root on the receiver. People run the remote side as
  root, or lose ownership silently.
- **Idea.** Support `--fake-super` (planned, P2-1), and make `xs backup` use it automatically when
  the remote user is not root, with one line saying so.
- **Size.** M.
- **Links.** P2-1.

---

## 5. Removable media: USB sticks, SD cards, cameras and phones

### U14. Sticks and cards just work

- **Today.** FAT32 and exFAT cannot hold owners, permissions, symlinks or 4 GB+ files (FAT32),
  keep times to 2 s, and reject `:`, `?`, `"` and others in names. `xs -a` to a stick prints a
  page of errors, then re-copies everything on the next run because the times never match.
- **Idea.** When the destination's filesystem is FAT or exFAT:
  - Drop `-o`, `-g`, `-p` and symlinks with one note, instead of an error per file.
  - Use `--modify-window=2` (FAT) automatically.
  - Check names before copying, and list the ones the stick cannot hold, with a choice to map
    them (`--fat-names=replace`).
  - Stop before a FAT32 copy of a file over 4 GiB, naming the file.
- **Size.** M.
- **Links.** The `rs/usb-progress` branch already detects removable destinations and syncs as
  data arrives. This builds on its detection.

### U15. Safe to unplug

- **Today.** A copy to a stick finishes long before the data is on it. People unplug and lose
  the tail.
- **Idea.** After a copy to a removable device, finish with `Synced. Safe to unplug.` once the
  device has flushed. `--eject` unmounts it as well.
- **Size.** S on Linux, S on macOS (`diskutil eject`).
- **Links.** `rs/usb-progress`.

### U16. Drain a camera or phone into dated folders

- **Today.** Importing a camera card is a copy of `DCIM/` into one folder, or a separate tool.
  Re-running copies duplicates, or misses new photos with recycled names (`IMG_0001.JPG` again).
- **Idea.** `xs import /media/card/DCIM ~/Pictures --by-date`: files go to
  `~/Pictures/2026/12/08/`, by EXIF date for photos and file time otherwise. A file already
  imported (same size and hash anywhere in the destination's index) is skipped. A recycled name
  with different content gets a suffix instead of overwriting. `--then-delete` removes from the
  card only what was verified on the destination.
- **Size.** M. EXIF date needs a small parser for JPEG, HEIC and the common RAW formats.
- **Links.** U8 (verified moves), F2 (destination index).

### U17. Undo the last run

- **Idea.** With `--trash` (U7), `xs undo DST` restores what the last run replaced or deleted,
  and removes what it added. It is for the case where the wrong source was copied over a good
  destination.
- **Size.** M, after U7. The run's itemized log is the record.

### U18. Write and check a disk image

- **Today.** Writing an ISO to a stick is `dd` with the right `of=` (one letter off wipes the
  wrong disk), then a separate checksum read-back that most people skip.
- **Idea.** `xs image write file.iso /dev/sdX` refuses any device that is not removable or is
  mounted, shows the device's model and size and asks once, writes with device-accurate
  progress, then reads the device back and compares hashes.
- **Size.** M.
- **Links.** F23 (block devices and images), `--write-devices`.

---

## 6. Comparing and checking

### U19. `xs diff A B`

- **Today.** To see how two trees differ, people run `-n -i` and read rsync's itemize codes
  (`>f.st......`), or `diff -r`, which reads every byte on both sides.
- **Idea.** `xs diff A/ B/` prints what differs in words, grouped: `only in A (12)`, `only in B
  (3)`, `content differs (4)`, `metadata differs (210: times)`. It uses the quick check by
  default and `-c` to hash. Works across hosts, since it is a dry run with a different printer.
  `--json` for scripts.
- **Size.** S–M.
- **Links.** F5 (verify).

### U20. Check a finished copy

- **Today.** After a big copy, people re-run with `-c -n` to check it, which is slow and whose
  output is hard to read when it is empty.
- **Idea.** `--verify`: after the copy, re-read each written file on the receiver and compare its
  hash with the sender's (the sender already hashes each block). The summary says `verified
  1,204 files`. `xs verify A/ B/` does the same for an existing pair (F5).
- **Size.** M.
- **Links.** F5.

### U21. Why was this file sent?

- **Today.** When a no-op run keeps sending the same files, the only clue is `-i`'s codes.
- **Idea.** `--explain PATH` (or `-ii`) says, for each file sent: `size differs (1,204 → 1,310)`,
  `time differs by 3,600 s (time zone or DST on FAT?)`, `destination missing`. The DST hint covers
  the most common surprise.
- **Size.** S.

---

## 7. Remote hosts

### U22. Short names for places

- **Today.** People type `user@nas.local:/tank/media/photos/` every time, or make shell aliases.
- **Idea.** `xs place add photos nas:/tank/media/photos`, then `xs -a ~/Pictures/ photos:`.
  Stored in `~/.config/xsync/places.toml`. A place can carry its own options (`--bwlimit`, an
  exclude file). `xs place list` shows them. ssh's own `Host` aliases still work as they do today.
- **Size.** S.
- **Links.** P1-15 (personal defaults), F17 (named jobs).

### U23. Free space before starting

- **Today.** A big copy fails at 97% with "No space left on device", having written most of the
  data under temporary names.
- **Idea.** Once the walk has an estimate, compare it with the receiver's free space
  (`statvfs`), counting files that will be replaced. Warn when it will not fit, and stop when
  `--confirm` is set. The receiver also stops cleanly at the first ENOSPC with one message, not
  one per file.
- **Size.** S.
- **Links.** U2.

### U24. Running the remote side with sudo

- **Today.** Copying into a root-owned path on a server needs `--rsync-path="sudo xs-rs"` and a
  sudoers rule that most people get wrong.
- **Idea.** `--remote-sudo` builds that command, checks first that `sudo -n` works, and explains
  the sudoers line to add when it does not.
- **Size.** S.

### U25. First contact with a new host

- **Today.** `xs-rs --install HOST` exists, and xs-rs falls back to rsync when the remote has no
  xs-rs, printing `falling back to rsync: REASON`. Nothing says how to stop falling back, and
  few people know about `--install`.
- **Idea.** Add the next step to that line: `nas has no xs-rs; using rsync. Run xs --install nas
  for faster transfers.` Show the hint once per host, remembered in the state directory.
- **Size.** S.

### U26. Tab completion of remote paths

- **Idea.** Shell completions for bash, zsh and fish, generated from the CLI table, including
  remote paths: completing `nas:/tank/me<Tab>` lists the remote directory over the existing ssh
  connection (with ControlMaster, so it is quick).
- **Size.** M.

---

## 8. Long transfers

### U27. Tell me when it is done

- **Idea.** `--notify`: a desktop notification at the end (libnotify on Linux, Notification
  Center on macOS), with the summary line and whether it failed. `--notify=CMD` runs a command
  with the summary in the environment, for phones (ntfy, Pushover) or chat.
- **Size.** S.

### U28. Keep the machine awake

- **Today.** A laptop sleeps in the middle of a 3-hour copy, and the ssh session dies.
- **Idea.** Hold a sleep inhibitor for the length of the transfer: `systemd-inhibit` on Linux,
  `IOPMAssertion` on macOS. On by default when the run is expected to take more than a few
  minutes; `--allow-sleep` turns it off.
- **Size.** S.

### U29. Run in the background, check later

- **Today.** People use `nohup`, `tmux` or `screen` and lose the progress.
- **Idea.** `xs --bg …` detaches, logs to the state directory and prints a job id. `xs status`
  lists running and recent jobs with their progress. `xs attach ID` shows the live progress bar
  again. `xs stop ID` stops cleanly.
- **Size.** M.
- **Links.** F17 (history), F19 (pause and resume), F20 (dashboard).

### U30. Pick up where it stopped

- **Today.** `--partial` resumes large files, but only if the user thought to pass it. A rerun
  without it starts each partial file again.
- **Idea.** Under its own name, keep partials by default for files above a size (say 64 MiB), in
  a hidden partial directory that the next run finds. When a run starts on a destination with
  partials from an earlier run, say `resuming 3 files (12 GB already sent)`.
- **Size.** S.
- **Links.** F19.

### U31. Be polite while the machine is in use

- **Idea.** `--nice`: low CPU and IO priority on both ends, and a bandwidth limit that backs off
  while other traffic is present. `--bwlimit` by time of day (`--bwlimit=08-18:5M,0`) for nightly
  jobs that run late.
- **Size.** S for priorities, M for the schedule.
- **Links.** D2 (background mode).

---

## 9. When something goes wrong

### U32. Errors that say what to do

- **Today.** Errors follow rsync's style: `rsync: [receiver] mkstemp "…" failed: Permission
  denied (13)`. Correct, but they leave the user to work out why.
- **Idea.** Under its own name, follow each common error with one hint:
  - Permission denied on the receiver: whether the parent is writable, and whether `-o`/`-g`
    need root.
  - "Operation not permitted" setting times or owners on FAT, NTFS or SMB: suggest `--no-o
    --no-g`, or name U14.
  - Host key or auth failures from ssh: name the ssh command to run by hand.
  - "Connection closed" from the remote: show the remote's stderr if there was any.
- **Size.** M (a table of causes and hints).

### U33. One message per cause, not per file

- **Today.** A permission problem on a folder of 50,000 files prints 50,000 lines.
- **Idea.** Group repeated errors: print the first few, then `… and 49,997 more under
  photos/2019/ (permission denied)` at the end. The full list goes to `--log-file`.
- **Size.** S.

### U34. Exit codes with a summary

- **Idea.** On exit 23 or 24, end with which files failed and why, grouped (U33), so a script's
  log says more than "some files could not be transferred".
- **Size.** S.

---

## 10. Choosing what to copy

### U35. Respect `.gitignore`

- **Today.** Copying a project copies `node_modules/`, `target/` and build output. People write
  long `--exclude` lists, or `-C`, which is a list from the CVS era.
- **Idea.** `--gitignore`: read `.gitignore` files as exclude rules, as git does, per directory.
  `.git/` itself is kept unless `--no-git-dir`.
- **Size.** M. git's rules differ from rsync's in small ways (negation, directory-only
  patterns).

### U36. Named exclude sets

- **Idea.** `--skip=junk` drops OS clutter (`.DS_Store`, `Thumbs.db`, `._*`, `.Trash-*`,
  `$RECYCLE.BIN`, `System Volume Information`). `--skip=caches` drops `.cache/`, `__pycache__/`,
  browser caches. `--skip=build` drops common build output. Each set is listed by
  `xs help skip`, and users can add their own in the config.
- **Size.** S.

### U37. Only some subfolders

- **Today.** Copying three folders out of a big tree needs an include/exclude chain that is
  famously hard to get right (`--include='a/***' --include='b/***' --exclude='*'`).
- **Idea.** `--only a,b,c/d`: copy just these paths under the source, keeping their place in the
  tree. It expands to the correct filter rules, and `--explain` shows them.
- **Size.** S.

### U38. Only recent files

- **Idea.** `--newer-than 7d` and `--older-than 1y`: select by modification time, for "send me
  today's logs" and for archiving old files out.
- **Size.** S.

---

## 11. Developers' loops

### U39. Deploy a folder and run something after

- **Today.** Deploying a build is a copy, then an ssh command to restart a service, in a script.
- **Idea.** `--then 'systemctl --user restart app'` runs a command on the receiving host after a
  successful transfer, only when something changed (`--then-if-changed`). The command's output
  shows in the summary.
- **Size.** S.

### U40. Keep a remote copy of a project in step

- **Today.** Editing locally and building on a remote box means rerunning a copy after each
  save.
- **Idea.** `xs -a --gitignore --watch ./ devbox:src/`, using F3's watch mode with a short debounce
  and only the changed paths. The first run is a normal copy, and later ones send only what
  the watcher saw.
- **Size.** S on top of F3.
- **Links.** F3.

### U41. Pull logs from many hosts

- **Idea.** `xs get 'web{1..4}:/var/log/app/*.log' ./logs/{host}/` copies the same path from
  several hosts into per-host folders, in parallel.
- **Size.** M.
- **Links.** P1-8 (wildcards in remote sources).

---

## 12. Learning the tool

### U42. Examples in the help

- **Today.** `--help` lists flags. The trailing-slash rule, mirroring and remote paths are learnt
  from blog posts.
- **Idea.** `xs help examples` prints a dozen everyday commands with one line each: copy, mirror,
  move, backup, pull a file, copy to a stick, compare. `xs help FLAG` explains one flag with an
  example. A man page generated from the same table.
- **Size.** S.

### U43. Explain a command before running it

- **Idea.** `xs --explain-cmd -avz --delete src host:dst` prints, in words, what the command will
  do: `Copy the folder src (not its contents) into host:dst/src, compressing; delete files in
  host:dst/src that are not in src; keep owners, groups, permissions, times and symlinks.` It is
  for learning and for checking a script.
- **Size.** S.

### U44. Did you mean?

- **Today.** Unknown options are refused, which is right, but the message only says they are
  unknown.
- **Idea.** Suggest the nearest known option (`--exlude` → `--exclude`), and for an rsync option
  xs-rs does not support, say so and point to the planned item.
- **Size.** S.

---

## 13. Choosing

| Item | Value | Size | Depends on |
|---|---|---|---|
| U1 trailing slash, U4 summary, U44 did you mean | Removes the most common confusion for almost nothing | S | — |
| U6 deletion guard, U5 `xs mirror` | Prevents the worst accident a sync tool can cause | S–M | — |
| U14 sticks and cards, U15 safe to unplug | Daily use, and a pain point every other tool leaves alone | M | `rs/usb-progress` |
| U19 `xs diff`, U21 why was this sent | Makes the tool's decisions visible | S–M | — |
| U23 free space, U33 grouped errors, U32 hints | Failures that explain themselves | S–M | — |
| U22 places, U25 first contact, U24 remote sudo | Shorter remote commands | S | P1-15 |
| U27 notify, U28 keep awake, U30 resume | Long copies finish without babysitting | S | — |
| U8 `xs mv`, U7 trash, U17 undo | Safe moves and an undo | M | P1-13 |
| U10–U12 backups | A backup with no script | M | `--link-dest` (P1-13) |
| U16 camera import, U18 disk images | New everyday jobs for the same engine | M | F2, F23 |
| U35–U38 choosing what to copy | Excludes people can write without a manual | S–M | — |
| U29 background jobs, U39–U41 developers' loops | Convenience on top of F3, F17 and F19 | S–M | F3, F17 |
| U9 rename detection | Saves re-sending reorganised trees | L | F2 |

### Suggested first batch

1. **U1, U4, U33, U44.** Output only, no new behaviour, so no risk to rsync compatibility.
2. **U6 and U5.** The deletion guard first, then `xs mirror` built on it.
3. **U23 and U28.** A copy that will not fit, or a laptop that goes to sleep, is the most common
   way a long run fails.
4. **U14 and U15**, merged with the `rs/usb-progress` branch.
5. **U19 and U21.** `xs diff` and `--explain` reuse the dry run and the itemize codes.

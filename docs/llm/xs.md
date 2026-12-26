# xs: copy and sync files, with rsync's command line

Use it to copy or mirror folders on this machine or over ssh, and to download large files.
Use [`xsum`](xsum.md) to compare two trees without copying.

- **Like:** rsync. Most rsync options work the same. What differs is below.
- **Changes:** files at the destination, here or on another machine.
- **Needs:** ssh with keys for `HOST:PATH`. xs on the other machine too, or it uses rsync there.
- **Can wait for input:** ssh can ask for a password or a host key. xs itself asks only with `--confirm`.
- **Don't use it when** you copy a file or two (`cp`), or a script already works with `rsync`.

It may be installed as `xs-rs` on older machines. The two names are the same program.

## Most common commands

Copy what is in a folder, then see that a second run has nothing to do:

```console
$ xs -ai project/ copy/
created directory copy
cd+++++++++ ./
>f+++++++++ README.md
cd+++++++++ src/
>f+++++++++ src/lib.rs
>f+++++++++ src/main.rs
$ xs -ai project/ copy/
```

Preview a sync that deletes, then run it so that it can be undone:

```console
$ echo old > copy/old.txt
$ xs -ani --delete project/ copy/
*deleting   old.txt
...
would transfer 0 files (0B), delete 1
...
$ xs -ai --delete --trash project/ copy/
*deleting   old.txt
...
$ xs undo copy/
put back   old.txt
undid the copy of ...
put back 1
```

Compare two folders. Exit 1 means that they differ:

```console
$ xs diff project/ copy/ # exits 1
only in B (1)
  old.txt
...
```

With other machines:

```sh
xs -a project/ alpha:backup/project/       # push
xs -a alpha:backup/project/ restored/      # pull
xs -a --reconnect big/ alpha:big/          # connect again and go on when the link drops
xs --checksum=sha256:HEX https://example.net/disk.iso downloads/
```

## What you need to know

- **The slash matters, as in rsync.** `xs -a project/ copy/` copies what is in `project`.
  `xs -a project copy/` makes `copy/project`.
- **Pass `-a`, or at least `-r`.** Without one, a folder is skipped and the exit code is still 0:

  ```console
  $ xs project copy2
  skipping directory project
  ```

- A copy replaces files at the destination whose size or time differs, without asking. It deletes
  only with `--delete`, `xs mirror` or `--remove-source-files`.
- A file with the same size and time but other contents is taken as unchanged. `-c` compares contents.
- Missing parent folders at the destination are created. `--no-mkpath` refuses instead.
- `xs mirror SRC/ DST/` is `-aHAX --delete` with guards. It refuses a destination that has nothing in
  common with the source, and deletes nothing when more than half would go. Prefer it to a bare
  `--delete`.
- If the other machine has no xs, a plain copy runs the real rsync instead. `--no-fallback` stops
  that. `mirror`, `backup`, `mv`, `--trash` and `undo` never fall back.
- `--checksum=TYPE:HEX` is for downloads only. `--checksum` alone is rsync's `-c`.
- A download doesn't replace an existing file unless you add `--allow-overwrite`.
- Options in `~/.config/xsync/config` are added to every copy. `--no-defaults` ignores them.
- **Not supported:** `--daemon`, `--write-batch`, `--read-batch` and `--copy-as`. An unknown or
  unsupported option exits 1 before anything is written. `rsync://` addresses go to the real rsync.

## Reading the result

A successful copy prints nothing. Add `-i` to list each change on stdout, or `--stats` for totals.
Errors go to stderr.

| Code | Meaning |
|---|---|
| 0 | Done |
| 1 | Wrong command, nothing written. For a download or a disk image: it failed |
| 2, 3 | Only for a download or a disk image: wrong command; unsafe disk |
| 11 | Nothing to undo, or no such run in the trash. Also rsync's file I/O error |
| 12 | Connection lost |
| 20 | Interrupted |
| 23 | Some files were not copied: each is named on stderr. The rest arrived |
| 24 | Some files vanished during the copy |
| 25 | A guard refused: too much to delete, the wrong folder to mirror into, or an outdated plan |
| 255 | ssh could not connect |

The other codes are rsync's. For a program, `--progress=json` writes events to stderr, one JSON
object per line. Read the last one, whose `type` is `done`:

```console
$ xs -a --progress=json project/ copy3/ 2>&1 | tail -n 1
{"type":"done","tool":"xs",..."exit_code":0,"success":true,..."files":3,...}
```

## Without a terminal

- Progress is off when stderr isn't a terminal, so nothing has to be turned off.
- `--confirm` needs a terminal. Save a plan instead, read it, and apply it:

  ```console
  $ echo new > project/new.txt
  $ xs --plan=changes -a --delete --exclude=old.txt project/ copy/
  ...
  >f+++++++++ new.txt
  xs: 1 to copy (4B), 0 to delete, ... other changes. Nothing is changed yet; do it with: xs --apply=changes
  $ xs --apply=changes
  ```

- Over ssh, use `-e 'ssh -o BatchMode=yes'` so that ssh fails rather than asks.
- `--watch` runs until it is stopped.

## Ask first

| Command | What it does | Preview |
|---|---|---|
| `xs --delete`, `xs mirror` | Deletes what the source lacks | `-n -i`, or `--plan=FILE` |
| `xs mv`, `--remove-source-files` | Removes the source after the copy | `-n` |
| `xs backup prune --yes`, `xs trash empty --yes` | Deletes backups or kept files for good | The same command without `--yes` |
| `xs --write-devices IMAGE /dev/DISK` | **Erases a disk.** Name the disk to the person | `--write-devices --dry-run` |
| `--force-device` | Also writes to a disk that is mounted or not removable. Never add it yourself | None |
| `xs --install HOST`, `xs --upgrade` | Installs a program | None |
| `--then`, `--remote-sudo` | Runs a command, or runs as root, on the other machine | `-n` |

## When it fails

| Message | Do this |
|---|---|
| `link_stat "X" failed: No such file or directory` | Check the source path. Exit 23 |
| `refusing to mirror into X` | Source and destination may be swapped. Check both before anything else |
| `refusing to delete N of M entries` | See what would go with `-ni`, and ask |
| `connection unexpectedly closed` | Run `ssh HOST true` to see ssh's own error |
| `has no trash` | The copy was made without `--trash`, so it can't be undone |

More: `man xs`, [commands with examples](../../xs/docs/commands.md).

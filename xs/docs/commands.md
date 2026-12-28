# xs commands

What each xs command does, when to use it, and what it does with your files. Every command also has
its own `--help`, and `man xs` lists the options.

| To | Use |
|---|---|
| copy files | [`xs SRC... DST`](#copy) |
| make one folder the same as another | [`xs mirror SRC/ DST/`](#mirror) |
| keep a dated backup | [`xs backup SRC... DST`](#backup) |
| move files | [`xs mv SRC... DST`](#move) |
| put a folder into one archive, here or on another computer | [`xs pack SRC... [HOST:]ARCHIVE`](#pack-and-unpack) |
| unpack one | [`xs unpack [HOST:]ARCHIVE FOLDER`](#pack-and-unpack) |
| empty a camera or phone into folders by date | [`xs import SRC... DST`](#import) |
| keep what a copy replaces or deletes | [`--trash`](#trash), then [`xs trash`](#look-in-the-trash) |
| take back the last copy | [`xs undo DST`](#undo) |
| see what a copy would do first | [`-n`, `--plan` and `--apply`](#look-first) |
| keep a copy up to date | [`--watch`](#watch) |
| survive a bad connection | [`--reconnect`](#reconnect) |
| put xs on another computer, or update it | [`--install`, `--upgrade`](#install-and-upgrade) |
| download from the web | [`xs URL`](#download) |
| write or save a disk image | [`xs IMAGE /dev/DISK`](#disk-images) |

## Paths

`SRC` and `DST` are folders or files here, or `HOST:PATH` on another computer, which is reached over
ssh. As with rsync, a slash at the end of a source matters:

```sh
xs -a photos  backup/      # makes backup/photos/
xs -a photos/ backup/      # copies what is in photos into backup/
```

`mirror`, `backup`, `mv`, `pack`, `unpack`, `trash` and `undo` are commands only as the first word. To copy a folder
that has one of those names, write it as `./backup`.

## Copy

```sh
xs -a ~/Projects/ /mnt/disk/Projects/
xs -a --progress photos/ nas:photos/
xs -a nas:photos/ photos/
```

The options are rsync's. `-a` keeps times, permissions, links and owners. A copy replaces files in
the destination that differ from the source by size or time (`-c` compares contents), and deletes
nothing unless you add `--delete`. Folders that are missing on the way to the destination are made,
and xs says which; `--no-mkpath` refuses instead. Files of 64 MB and more that are cut off go on from where they
stopped on the next run.

xs warns when the files do not fit in the destination. `--confirm` works out what there is to copy
and whether it fits first, and asks before it starts.

### Watch a long copy

```sh
xs -a --tui photos/ nas:photos/
```

`--tui` shows the copy on the whole terminal: how far it is, the speed of each second, the files on
their way and what each worker is at (`L` lists a folder, `R` reads files, `W` writes them, `·`
waits, `-` is held back). Errors and the names that `-v` prints are shown at the bottom, and printed
as usual once the view closes.

| Key | |
|---|---|
| space or `p` | hold the copy; again to go on |
| `-` and `+`, or the arrows down and up | a lower or higher rate; from no limit, `-` starts below the speed of now |
| `0` | no limit |
| `[` and `]` | fewer or more workers at this end, at least one |
| `q` | back to the usual display; the copy goes on |
| Ctrl-C | stop the copy |

Good to know:

- Held, a copy still sends a few bytes every few seconds, so that the connection stays open.
- When you copy from another computer, that one keeps to a `--bwlimit` you gave, so the keys can only
  go below it. With `--timeout` it would take a held copy for a dead one, so then the rate and pause
  keys do nothing.
- On one computer, files over 512 KiB are cloned where the disk can do that, which is over at once
  and follows no rate. Between two other computers with `--direct`, the data does not pass here, so
  there is nothing to hold.
- `--watch` can't be combined with it.

For a long copy on a server, `--metrics=9100` answers `http://127.0.0.1:9100/metrics` with the same
counts for Prometheus while the copy runs. Give an address, as in `--metrics=0.0.0.0:9100`, for other
computers to see them too. The page has numbers only, no names of files, folders or hosts, and
nobody can control the copy through it.

### Your own defaults

Options you always want go in `~/.config/xsync/config`, one to a line:

```text
# keep what a copy replaces or deletes
--trash
--exclude=.DS_Store
```

They apply to copies and `xs mirror`, not to the other commands. An option on the command line wins
over them, and `--no-defaults` ignores them for one run.

## Mirror

```sh
xs mirror photos/ /mnt/disk/photos/
```

Makes the destination the same as the source, so files that the source does not have are
**deleted** from the destination. It is `-aHAX --delete` with two guards: it deletes nothing if more
than half of the destination would go, and it refuses a destination that has nothing in common with
the source. It does not make missing folders on the way to the destination, as they are usually a
wrong path or a disk that is not mounted. Add `--trash` to be able to take it back.

## Backup

```sh
xs backup ~/photos/ nas:backup/photos/                                # make one
xs backup list nas:backup/photos/                                     # which there are
xs backup versions nas:backup/photos/ 2019/beach.jpg                  # when a file changed
xs backup restore --from=2026-12-01 --to=found nas:backup/photos/ 2019
xs backup prune --keep=daily=7,weekly=4,monthly=12 nas:backup/photos/  # shows what would go
```

Each backup is a folder with its date, with everything in it. Files that did not change are hard
links to the backup before, so they take no more room. `latest` leads to the newest. A backup that
is cut off never gets a dated folder; run the command again.

`restore` copies into the folder you name and replaces nothing there. `prune` deletes only with
`--yes`.

## Move

```sh
xs mv photos/2019 /mnt/disk/archive/      # makes archive/2019
xs mv photos/2019 nas:archive/
xs mv nas:inbox/ inbox/                   # what is in it; the empty inbox stays on nas
```

On one disk, files are renamed, which is immediate. Otherwise xs:

1. copies them, as `xs -aHAX` does;
2. reads both sides again, compares their contents, and makes sure the copy is written to the disk;
3. only then removes the source.

A file stays in the source, and xs says so and ends with exit code 23, if it could not be copied, if
it differs, or if it changed in the meantime. Run the same command again to go on. Files left out
with `--exclude`, `--max-size` and the like stay too.

- Folders are merged with what is there. A file with the same name is replaced, as in a copy;
  `--trash` keeps the old one, and `--ignore-existing` leaves both where they are.
- A file in the destination with the same size and time but other contents is not replaced. The check
  finds it, and the source stays. `xs mv -c` replaces it.
- It works to or from another computer, not between two others, and both need this version of xs.
- `xs undo` does not take back a move, because the source is gone. Move the files back instead.

## Pack and unpack

```sh
xs pack --gitignore project nas:backups/project.tar.zst
xs unpack nas:backups/project.tar.zst restored/
xs pack --encrypt-to=me project nas:backups/project.tar.zst.age
```

`pack` puts folders and files into one archive, which suits many small files and disks that are slow
with them. The other computer needs only ssh and a shell. This one needs `xc`, the suite's archiver,
beside `xs` or on the `PATH`.

- The archive's name says its format: `.tar`, `.tar.gz`, `.tar.bz2`, `.tar.xz`, `.tar.zst`,
  `.tar.lz4`, `.zip` or `.7z`. A tar also keeps owners, hard links and extended attributes.
- `project` packs the folder and `project/` what is in it, as in a copy. `--exclude`, `--gitignore`,
  `--max-size`, `-x` and the like choose what goes in, and `-n` names it without writing anything.
- An archive that is there stays, unless you add `--overwrite`. The new one gets its name only once
  it is complete, also when the connection is lost.
- `--encrypt-to=KEY` encrypts the archive before it leaves this computer, to a key that
  `xc key new NAME` made or to a public key. `unpack` finds your own key by itself.
- `unpack` changes nothing when a file is there already, unless you add `--overwrite`,
  `--skip-existing` or `--keep-newer`. After an error, Ctrl-C or a lost connection it takes away what
  it had written.
- The exit code is 25 when something was in the way and 23 when a file could not be read. The archive
  then has the others.

Both commands work from this computer: they pack what is here, and unpack to here. For a folder that
changes, use [`xs backup`](#backup), which stores only what changed.

## Import

```sh
xs import /Volumes/CARD/DCIM photos/                 # photos/2026/12/08/IMG_0001.JPG
xs import -n /Volumes/CARD/DCIM photos/              # say what would go where
xs import --then-delete --by=month /media/card/DCIM photos/
```

Each file goes to the folder of the day it was taken. A photo's EXIF says which day that is; videos,
and raw files that xs cannot read, such as Canon's CR3, go by the time of the file. Files that belong
together, such as `IMG_0001.CR3`, `IMG_0001.JPG` and `IMG_0001.xmp`, go to the same day.

- A file that is anywhere in the destination already, under any name, is not copied again. xs compares
  the contents of files of the same size, so the second import of a card is quick.
- Nothing in the destination is replaced. If another photo has the name already, the new one becomes
  `IMG_0001-1.JPG`.
- `--then-delete` removes a file from the card once its copy is written to the disk, read back and the
  same. That includes the files that were there already. The card's folders stay, and so does every
  file that could not be copied, which xs names.
- Hidden files and links stay where they are, and xs says how many.
- It works between folders on this computer, a card or a mounted phone included. Neither may be
  inside the other.

## Trash

```sh
xs -a --delete --trash photos/ /mnt/disk/photos/
xs mirror --trash photos/ nas:photos/
```

With `--trash`, files that a copy would replace or delete are moved into `DST/.xs-trash/`, in a
folder with the time of the run. They are moved, not copied, so this is quick, but they take up room
until you empty the trash. Nothing empties it by itself.

It does not work with `-b`, `--inplace`, `--append` or `--write-devices`, and both computers need
this version of xs.

**Careful:** xs never copies or deletes the trash folder at the top of a destination. rsync, or an
older xs, run with `--delete` to the same destination does not know it and would delete it.

### Look in the trash

```sh
xs trash list nas:photos/                                    # the runs
xs trash list nas:photos/ 2026-12-23T14-36-22                # the files one run kept
xs trash restore nas:photos/ 2026-12-23T14-36-22 2019/a.jpg  # put a file back, or all without a name
xs trash empty --older-than=30d nas:photos/                  # shows what would go
xs trash empty --older-than=30d --yes nas:photos/            # deletes it for good
```

`restore` puts files back where they were. What is there now goes to the trash in turn.

## Undo

```sh
xs undo -n nas:photos/     # show what it would do
xs undo nas:photos/
```

Takes back the last copy that was made with `--trash`: files it replaced or deleted come back, and
files it added go to the trash. Run it again to take back the copy before that.

A file that you have changed since the copy is left as it is, and xs says so and ends with exit code
23. `--force` takes it back too; your changed file goes to the trash.

Without `--trash`, nothing was kept and a copy cannot be undone.

## Look first

```sh
xs -ani --delete photos/ nas:photos/                 # show each change, and make none
xs --plan=changes -a --delete photos/ nas:photos/     # save what would change, to read
xs --apply=changes                                   # do exactly that
```

`-n` works with every command that copies, and with `xs undo` and `xs trash restore`. A plan is a
text file. `--apply` works everything out again first, and does nothing if either side has changed
since (exit code 25). Plans do not work with `xs backup` or `xs mv`.

## Watch

```sh
xs -a --watch site/ web:site/
```

Copies once, then stays running and copies each change as it happens, until you stop it with Ctrl-C.
Linux and macOS report changes themselves; on other systems, and for network drives on macOS, it
looks every minute.

## Reconnect

```sh
xs -a --reconnect big/ nas:big/
```

When the connection is lost, connects again and goes on with the file that was cut off. It gives up
after 12 failures in a row, or the number in `--reconnect=N`. It is only for copies to or from
another computer.

## Install and upgrade

```sh
xs --install nas     # put xs at ~/.local/bin/xs on nas, or update it there
xs --upgrade         # replace this xs with the latest release
```

Both use signed releases, and refuse an older version than the one that is there unless you add
`--force`. A computer without xs is reached with rsync instead, for a plain copy. `mirror`,
`backup`, `mv`, `--trash` and `undo` need xs there.

## Download

```sh
xs https://example.org/large.iso ~/Downloads/
xs --checksum=sha256:HEX https://example.org/large.iso
xs --download --input-file=list.txt ~/Downloads/
```

Downloads in several parts at once and goes on with a download that was cut off. It does not replace
a file unless you add `--allow-overwrite`.

## Disk images

On Linux only.

```sh
xs --write-devices --dry-run image.iso.xz /dev/sdX    # check the target first
xs --write-devices image.iso.xz /dev/sdX
xs /dev/sdX backup.img.zst
```

Writing an image **erases the disk**. xs refuses one that is mounted, in use or not removable unless
you add `--force-device`, and reads the disk back afterwards to check it.

## Exit codes

The ones you are most likely to see; the others are rsync's.

| Code | Meaning |
|---|---|
| 0 | Everything was done |
| 1 | The command was wrong, and nothing was done |
| 4 | The xs on the other computer cannot do this |
| 11 | There is nothing to undo, or no such run in the trash |
| 12 | The connection was lost |
| 23 | Some files could not be done, and are named |
| 24 | Some files went away while they were being copied |
| 25 | A guard stopped it: too much would be deleted, or a plan no longer holds |

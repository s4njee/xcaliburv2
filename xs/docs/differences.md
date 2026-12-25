# How xs differs from rsync

xs takes rsync's command line and is meant to leave the same files behind. This page is for the cases where it does not. [features.md](features.md) lists what xs has, and [protocol.md](protocol.md) describes what it says to the other end, which is not rsync's protocol.

CI runs `xs/tests/difftest.py` for every change to xs. It gives over 600 copies to both programs and compares the results. `options_test.py` and `difffuzz.py` compare each option, and random combinations of them, when somebody runs them. What those two leave out, and why, is in the tables at the end, which `xs/tests/differences.py` writes.

A copy of the program that is named `rsync` leaves out most of what xs does on its own.

## What you may notice

- **Deletions come last.** Whichever `--delete-…` you give, xs deletes at the end, once every file is in place. With `-i` or `-v` it lists them where rsync does.
- **After a read error in the source nothing is deleted.** rsync deletes until it meets the error. With `--ignore-errors` both delete, but xs keeps what is in the destination's copy of a folder that it could not read, and rsync deletes that too.
- **Missing parent folders of the destination are made.** `--no-mkpath` refuses, as rsync does without `--mkpath`.
- **A large file whose copy stops is continued.** xs keeps the start of a file of 64 MiB or more in a hidden `.xs-partial` folder beside it, and the next run goes on from there. `--no-partial` turns it off.
- **A copy on one disk may share storage.** Where the disk can, xs clones a file and doesn't write it again. `--no-clone` turns it off.
- **A slow link is compressed without `-z`** in a push. `--no-auto-compress` turns it off.
- **Without xs at the other end, rsync runs.** `--no-fallback` stops that.
- **Settings are read from `~/.config/xsync/config`** and `$XSYNC_OPTS`. `--no-defaults` ignores them.

## Smaller differences

Tried side by side with rsync 3.5.1 on a Mac.

- With several sources and a destination that is not there yet, xs makes a folder of that name and puts them in it. When only one of them exists, and it is a file, rsync gives it that name.
- `-u` also keeps a destination file that is newer by less than a second.
- When the destination folder itself is read-only, xs reports an error and writes nothing in it, unless `-p` gives it the source's mode. rsync makes it writable for the copy. Both do that for the folders inside it.
- With `--remove-source-files` and `-L`, a link in the source stays, with a message, when the file it leads to was removed first.
- `-b` with `--inplace` gives the backup the old file's time, without `-t` too.
- With `-H` and `--link-dest`, `-b` keeps every name of a linked file that it replaces. rsync keeps all but the first.

## Not supported

`--daemon`, `--write-batch`, `--only-write-batch`, `--read-batch` and `--copy-as` are refused before anything is written. An address of rsync's daemon (`rsync://`, `host::module`) goes to the real rsync. [features.md](features.md#17-not-supported) also lists the options that are taken and do nothing.

## Combinations

Found by comparing random runs. The other results of these combinations were not compared.

<!-- combinations, from differences.py -->
| Combination | What differs |
|---|---|
| `--fake-super` with `-A` | xs refuses the pair: --fake-super does not keep ACLs |
| `--fake-super` with `--link-dest`, `--compare-dest` or `--copy-dest` | rsync compares a real symlink there with the file it would keep one in |
| `--fake-super` with `--backup-dir` | How each stands in for a backup directory's mode |
| `--fake-super` with `--safe-links` | rsync keeps no backup of a real symlink there |
| `--cc=none` with `-c` | rsync refuses the pair only once it reaches a file |
| `-R` and rule files, with `--delete-*`, `--delay-updates` or `-m` | Without incremental recursion rsync leaves out the rule files above a -R source |
| Two sources and rule files | rsync holds the second directory's own entries against the first one's rule files |
| `--delete-delay` and rule files | rsync deletes a noted directory's contents by its own rule files alone |
| `--max-delete=N`, which deletions | Which deletions come first, and so are made |
| `-y` with `--link-dest`, `--compare-dest` or `--copy-dest` | rsync's -y sees the files it has just put there from the alternate directory |
| `-S` with `--append` | rsync writes zeros over what is there |
| `--delete-after` with a `--backup-dir` in the destination | rsync then finds the backups there to delete, and backs them up |
| `-k` with `-K` | A link that both stand for a directory: which one's time is set |
| A pull with `-R` and filters | A pulling rsync refuses an implied directory its rules exclude |
| A pull of `DIR/..` | rsync refuses the names it gets for a pull of `DIR/..` |
| `--existing` with two sources | rsync makes the destination for the second source's own entry |
| `-m` with a folder that two sources have | rsync's -m keeps an empty directory that two sources have |
| `-m` with a folder and one inside it as sources | The same, for a directory and one inside it |
| `-H` with a source given twice | rsync links nothing it has listed twice |
| `-R` and rule files, with two sources in one folder | Of two names with the same parent rsync reads the rule files above for the first alone |
| A push with `--delete-missing-args` and filters | A pushing rsync deletes what a rule excludes, a local one does not |
| `--no-implied-dirs` with `--delete-missing-args` | rsync does not make the directory above a missing name |
| `--delete-missing-args` with a source given twice | rsync counts a missing argument given twice as two |
| `--remove-source-files` with a source that is also the alternate folder | A source that is the alternate directory too |
| `--existing` with an empty folder where a dead link is | An empty directory for a link that leads nowhere: rsync makes it |
| `-T` with `..` | rsync 3.5.2 opens no temporary file through `..` |
| `--append` with `--partial-dir` | Refused by both in different words |
<!-- end of combinations -->

## Single options

<!-- options, from differences.py -->
| Option | What differs |
|---|---|
| `--server` | Both wait for a client, and end in their own way when there is none |
| `-M--quiet` | In a local copy rsync 3.2.8 makes a directory beside the destination for it |
| `-M --quiet` | In a local copy rsync 3.2.8 makes a directory beside the destination for it |
| `--list-only --write-batch=x` | xs lists, and writes no batch file for it |
| `--read-batch=/nonexistent` | xs has no batch files, and says so (exit 1) |
| `--write-batch=/dev/null` | xs has no batch files, and says so (exit 1) |
| `--contimeout=3` | xs gives it to ssh, so it is not for a daemon alone |
| `--remote-option=--version-x` | xs knows which options the other end takes, and refuses the rest itself |
| `--files-from=/dev/null` | rsync 3.5 fails on a closed descriptor when standard input is /dev/null |
| `-a --files-from=/dev/null` | rsync 3.5 fails on a closed descriptor when standard input is /dev/null |
<!-- end of options -->

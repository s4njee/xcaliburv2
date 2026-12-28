# xd: run a command on each of many files, over several machines

- **Like:** `fd -x`. `fd` finds the files on this machine, and `xd` runs the command for each, here and on the
  workers in xdis's settings.
- **Changes:** whatever the command changes.
- **Needs:** `fd`, unless you give it a list with `--xd-files`. For other machines, `xdis` there and ssh without a
  password. Without settings it uses this machine alone.
- **Can wait for input:** no.
- **Don't use it when** one machine is fast enough. Use `fd -x` or `xargs -P`.

For hundreds of files or many hours, use [xdis](xdis.md): it checks each result and remembers what failed. On one
machine, `fd -x` or `xargs -P` does the same as `xd`.

## Most common commands

Look first, then run. Without `-x`, `xd` lists the files as `fd` does. `--xd-dry-run` prints each command:

```sh
xd -e wav                                       # which files?
xd -e wav --xd-dry-run -x flac {} -o {.}.flac   # which commands?
xd -e wav -x flac {} -o {.}.flac                # run them
```

With a list of files instead of `fd`:

```console
$ find project/src -name '*.rs' -print0 > list
$ xd --xd-files list --xd-dry-run -x cp {} {.}.bak 2>/dev/null | sort
any worker	cp project/src/lib.rs project/src/lib.bak
any worker	cp project/src/main.rs project/src/main.bak
$ xd --xd-files list -x cp {} {.}.bak 2>/dev/null
$ ls project/src
lib.bak
lib.rs
main.bak
main.rs
```

## What you need to know

- **`-x` takes everything after it**, up to a `;`. Put `fd`'s options and `xd`'s own before it.
- **Placeholders are `fd`'s:** `{}` the path, `{.}` without its extension, `{/}` the name, `{//}` the folder, `{/.}` the
  name without its extension. With none of them, the path is added at the end.
- **No shell is involved.** For pipes and redirection write `-x sh -c 'wc -l < "$1" > "$1.count"' sh {}`. Don't put `{}`
  inside the script: a file name could then run as code.
- **Write results beside the input, with a relative path.** Another machine sees only a copy of that one file, under the
  same path. What the command creates or changes beside it comes back. Anything it writes elsewhere, such as in `/tmp`
  or under an absolute path, stays there. Other files that it needs aren't there.
- **`fd` skips hidden files and what `.gitignore` lists.** Add `-H` and `-I` to include them.
- **A list needs a NUL after each path.** Write it with `find -print0`. Paths are relative to the current folder.
- `-X` runs one command with all files. `fd` does that, on this machine only.
- **A command that fails on another machine leaves your file as it was.** One that fails on this machine may leave it
  half-written.
- Output comes in the order in which commands end, not in the order of the files.
- An interrupted run goes on when you repeat the same command in the same folder. `--xd-fresh` starts over.
- `-j N` limits how many run at once, over all machines. `--xd-hosts local=2,alpha=8` chooses machines.

## Reading the result

| Code | Meaning |
|---|---|
| 0 | Every command succeeded, or no file matched |
| 1 | At least one command failed, or a path in the list doesn't exist. The others ran |
| 2 | Wrong command |
| 20 | Interrupted |

It doesn't say which files failed. Let the command report it, for example with
`-x sh -c 'COMMAND "$1" || { echo "failed: $1"; exit 1; }' sh {}`. After a run that ended, the same command runs
again for every file, and not only for those that failed.

## Ask first

`xd ... -x` runs a command on many files, and on every machine in the settings. Show the person the output of
`--xd-dry-run` first. `--xd-apply-deletes` also deletes files here that a command deleted on another machine.

## When it fails

| Message | Do this |
|---|---|
| `run fd: No such file or directory` | Install `fd`. On Debian and Ubuntu it is called `fdfind`. Or use `find -print0` and `--xd-files` |
| `has a path on each line` | Make the list with `find -print0` |
| `paths in the list do not exist` | Run `xd` in the folder where you made the list |
| `no host ... has role "xdis"` | Nothing is wrong. It uses this machine only |

More: `man xd`, `man fd`, and `xd --xd-help`. `xd --help` is `fd`'s help.

# xt: run a command at a time, on an interval, or when files change

Use it for a time limit, a repeat with an end, or a wait for a file. For a long command whose output you want
later use [xq](xq.md).

- **Like:** `at`, `timeout`, `watch` and `entr` in one program.
- **Changes:** whatever the command changes. `--detach` saves a timer for the account.
- **Needs:** nothing. `--detach` needs systemd on Linux; on macOS it uses LaunchAgents.
- **Can wait:** yes, it stays in the foreground until the time has come. See the next section.
- **Don't use it when** it should run every day for years. Use `cron` or a systemd timer.

## How not to get stuck

- **`xt` without arguments** is a stopwatch for a person. Without a terminal it exits 2.
- **A time with a command blocks your shell until then.** `xt 9h -- COMMAND` waits 9 hours. Add `--detach`,
  or use `xq --at`.
- **`xt every` never ends by itself.** Always add `--count N` or `--until TIME`. Even `--exit-on-success` needs
  one of them, for the case that nothing succeeds.
- **`xt on PATH` waits for a change** that may never come, and then goes on watching. Add `--count 1`, and run it
  under a limit if your shell has none.
- A time more than 24 hours away asks a person. Without a terminal it exits 3. Add `-y`.

## Most common commands

Limit how long a command may take:

```console
$ xt -k 1s -- sleep 5 # exits 124
$ xt -k 10s -- sh -c 'echo done; exit 5' # exits 5
done
```

Repeat it, with an end:

```console
$ xt every 1s --count 2 -- echo tick
tick
tick
$ xt every 1s --count 10 --exit-on-success -- test -d project
```

See what a time means before you use it:

```console
$ xt --dry-run 02:00 -- make
xt: ...02:00: "make"
$ xt 30h -- true # exits 3
xt: timer is more than 24 hours away; continue? Pass --yes to confirm.
```

```sh
xt --detach 02:00 -- ./backup.sh    # prints an ID and returns; runs at 2 am
xt ls                               # detached timers that are waiting
xt log ID                           # the output of one
xt on src/ --count 1 -- make        # wait for one change, then run make
xt on in/ --count 1 -- ./take '{}'  # {} becomes the changed paths, one argument each
xt every 5m --until 18:00 -- ./poll # until a time
```

## What you need to know

- **The command goes after `--` or `-x`.** `xt -k 10s make` reads `make` as a time, and exits 2.
- **No shell is involved.** For pipes, globs and `&&` write `-- sh -c 'a && b'`.
- **A time is written** `25m`, `1h30m`, `09:00`, `tomorrow 09:00`, `friday 18:00` or `2026-12-25T09:00`. A time of
  day means its next occurrence, in the local time zone.
- `-k` limits the command and not the wait. It sends TERM to the command and what it started, and KILL 10 seconds
  later. `--grace` changes the 10 seconds.
- `every` starts at once, and doesn't wait for the first interval. If a run takes longer than the interval, the
  next one is skipped.
- `on` ignores what `.gitignore` lists, unless you add `--all`. It doesn't see changes made before it started.
- With `every` and `on`, the command can't read stdin.
- A detached timer keeps the folder and the environment you had. Don't put keys in either.
- `--notify=ntfy:TOPIC` sends a message to a public server. Ask first.

## Reading the result

| Code | Meaning |
|---|---|
| The command's own | After several runs, that of the last one |
| 1 | `xt` failed, for example because the program doesn't exist |
| 2 | Wrong command or time |
| 3 | More than 24 hours away, without `-y` |
| 20 | Interrupted |
| 124 | Stopped by `-k` |

A command can exit with 1, 2, 3 or 20 itself. A line on stderr that starts with `xt:` says that it was `xt`.

`--progress=json` writes one line to stderr for each run, with its `exit_code`.

## Ask first

| Command | What it does |
|---|---|
| `xt --detach TIME -- COMMAND` | Runs after you are gone. Tell the person the ID, and `xt cancel ID` |
| `xt cancel ID` | Stops a timer, and its command if it is running. Check `xt ls` first: it may not be yours |

## When it fails

| Message | Do this |
|---|---|
| `is not a time or day` | Put `--` before the command |
| `timer is more than 24 hours away` | Check the date, then add `-y` |
| `No such file or directory` | The program isn't on the `PATH`, or the line needs `sh -c` |
| Nothing happens | It is waiting. `--dry-run` shows for what |

More: `man xt`.

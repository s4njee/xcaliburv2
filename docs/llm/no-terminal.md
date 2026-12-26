# Running without a terminal: what hangs, what asks, and how to avoid it

You usually run commands with no terminal and no input. Most of these tools notice that: they show no progress bars, ask
nothing, and stop with an error where a person would have to answer. This page lists the rest.

## What doesn't end by itself

| Command | What it does | Use instead |
|---|---|---|
| `xt every 5s -- COMMAND` | Repeats for ever | Add `--count N` or `--until TIME` |
| `xt on DIR -- COMMAND` | Waits for a change, again and again | Add `--count 1` |
| `xt 02:00 -- COMMAND` | Holds your shell until then | `xt --detach 02:00 -- COMMAND`, or `xq --at 02:00 COMMAND` |
| `xq wait` | Waits for every job, also other people's | `xq wait JOB` |
| `xq log -f JOB` | Follows a job until it ends | `xq log JOB` |
| `xs --watch SRC DST` | Copies each change until it is stopped | `xs -a SRC DST` |
| `xon HOSTS -- COMMAND` | Has no time limit | `xt -k 60s -- xon HOSTS -- COMMAND` |
| `xrecv` | Waits for a sender | `xs`, if you have `ssh` |
| `xsh stats HOST` | Prints until it is stopped | `xsh stats HOST` with `head -n 1` after a pipe |

Give any command an end with `xt -k TIME -- COMMAND`. It exits 124 when the time is up. That also works on macOS, which has
no `timeout`:

```console
$ xt -k 1s -- sleep 30 # exits 124
```

For work that takes longer than your shell may wait, queue it, and look later:

```console
$ xq -n slow sleep 1
1
$ xq wait slow
$ xq log slow
```

## What needs a person at a terminal

These don't hang. They stop, and most say what to use:

```console
$ xtop # exits 1
xtop: a terminal is needed for the screen...
$ xdu project # exits 2
xdu: browsing needs a terminal; use -o FILE (or -o -) to write the scan
$ xt # exits 2
xt: the stopwatch needs a terminal; give a time or a command
$ xt 30h -- true # exits 3
xt: timer is more than 24 hours away; continue? Pass --yes to confirm.
```

| Command | Without a terminal | Use instead |
|---|---|---|
| `xtop` | Exits 1 | `xtop --json` |
| `xdu DIR` | Exits 2 | `xdu -o FILE DIR`, or `du` |
| `xt` | Exits 2 | There is no use for it |
| `xt TIME`, more than 24 hours away | Exits 3 | `-y`, when the date is right |
| `xs --confirm` | Stops | `xs --plan=FILE`, then `xs --apply=FILE` |
| `xc` with an encrypted archive | Fails | `--password-file FILE` |
| `xc extract` over existing files | Exits 6 | `--on-conflict skip`, or another folder |
| `xdis view` | Stops | `xdis status --json` |
| `xdis clean RUN` | Stops | `--yes`, after a person agreed |
| `xnet test --hosts ...` | **Prints `Cancelled.` and exits 0** | `--yes`, after a person agreed |
| `xsend --pair`, `xsh pair` | Asks for a PIN that is on another screen | A person has to do it |

A `--yes` is for a question that a person has answered. Don't add it only to make an error go away.

## What ssh asks

Tools that reach other machines use `ssh`, which can ask for a password or about an unknown machine. `xon`, `xq --on`,
`xdis`, `xtop --host`, `xsum` and `xnet` tell `ssh` never to ask, so they fail with an error. **`xs` runs plain `ssh`, as
rsync does.** Make it fail too:

```sh
xs -a -e 'ssh -o BatchMode=yes' project/ alpha:project/
ssh -o BatchMode=yes alpha true     # does a login work without a password?
```

If that fails, a person has to log in once by hand, or set up a key. Never accept an unknown host key by yourself.

## Input

- **`xt on`, `xt every`, `xq` and `xon` give their command no input.** Put it in a file, and read that in
  the command: `xq -s 'sort < names.txt'`.
- `-` as a file name means stdin, as in `xsum -c -`. Without a pipe before it, the input is empty or the command waits.
- A program that you start can ask questions too. Add its own option, such as `-y`, or `< /dev/null`.

## Output

- Progress bars and colours turn off when the output isn't a terminal. `NO_COLOR=1` turns colours off everywhere.
- No tool opens a pager when stdout isn't a terminal. `man` may: use `MANPAGER=cat man xs`.
- To watch a long command, use `--progress=json`. See [Results](results.md).
- In a pipeline you see only the last command's exit code. Write `set -o pipefail` first.

## Variables

| Variable | What it does |
|---|---|
| `NO_COLOR=1` | No colours |
| `XCAL_HOSTS=FILE` | Another [hosts.toml](hosts.md), such as one for a test |
| `XCAL_XQ_DIR=DIR` | A queue of its own, with its own daemon. Use a short path, and `xq shutdown` at the end |
| `XCAL_XDIS_DB=FILE`, `XCAL_XDIS_CONFIG=FILE` | Another record of runs, and other settings, for `xdis` and `xd` |

With `XCAL_XQ_DIR` you can try something without touching the jobs of the account:

```console
$ mkdir /tmp/q$$ && export XCAL_XQ_DIR=/tmp/q$$ && xq -f echo hello 2>/dev/null; xq shutdown; rm -r /tmp/q$$
hello
...
```

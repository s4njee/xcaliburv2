# xdis: large batches of files over several machines

For one command on each of hundreds of files, for comic archives, and for video. It checks each result before it
publishes it, and a run that was stopped goes on later.

- **Like:** GNU parallel with `--resume`, over ssh.
- **Changes:** the output folder. With `--in-place`, the originals. It also makes `.xdis/` in the input or output folder.
- **Needs:** the tools that the job names. For other machines, `~/.config/xcalibur/xdis.toml` and ssh without a password.
  Without settings it uses this machine alone.
- **Can wait for input:** no. Without a terminal, `xdis clean` needs `--yes`.
- **Don't use it when** it is a handful of files.

For those use [xd](xd.md) or a loop. [`xdis2`](xdis2.md) will replace the video part, but it isn't finished.

## A command on every file

Describe the job in a file. `{input}` and `{output}` must be whole arguments, and no shell is involved:

```console
$ cat > job.toml <<'END'
> kind = "command"
> match = ["*.rs"]
> output_extension = "gz"
> command = ["sh", "-c", 'gzip -c "$1" > "$2"', "sh", "{input}", "{output}"]
> verify = ["gzip", "-t", "{output}"]
> tools = ["gzip"]
> END
$ xdis run command --job job.toml --output out project
...
Started run ...
...
2 files: 2 converted.
...
$ find out -name '*.gz' | sort
out/src/lib.gz
out/src/main.gz
```

`verify` decides whether a result is good. Without it, any output of a command that exits with 0 counts.

Look at runs:

```console
$ xdis runs
...
RUN ...
... completed  exec  2/2 ...
$ xdis failures
...
```

## Comics and video

```sh
xdis run comics-avif --output ~/comics-avif ~/comics     # CBZ and ZIP, pages to AVIF. Needs avifenc
xdis av1 --dry-run --output ~/av1 film.mkv               # how it would be split, without encoding
xdis av1 --host alpha --crf 30 --preset 6 --output ~/av1 film.mkv
xdis report ~/av1/film.av1.mkv                           # quality per scene, after --target vmaf:93
xdis ladder --spec ladder.toml --output ~/streams film.mkv
```

`xdis av1` takes its other machines from `--host`, and `xdis run` takes them from the settings.

## A run from start to end

1. Try the job on a small folder first. A wrong command fails on every file, and each is then remembered as failed.
2. Start it with `xq -n convert xdis run ...` if it takes longer than your shell lives.
3. `xdis status` shows the newest active run, also while it works.
4. Ctrl-C once, or an interrupt signal, lets the files in progress finish. Twice stops within 5 seconds.
5. **Run the same command again to go on.** Files that are done aren't done again. Another option or folder is
   another run.
6. `xdis failures` lists what failed and why. Fix the cause, then run the same command with `--retry-failures`.
7. `xdis clean RUN --yes` removes what an unfinished run left behind. `RUN` is the name that `xdis runs` shows. An active
   run also needs `--abandon`.

## What you need to know

- **A second run of the same command leaves the files that failed alone**, says `1 files failed before`, and exits 1. That
  goes on until `--retry-failures` converts them, or they change or are gone.
- Don't start a second run over the same input while one works.
- **It never replaces a file in the output folder.** `--in-place` replaces the originals and keeps no backup.
- `match` compares names without regard to case, in all subfolders. The output keeps the subfolders.
- `xdis doctor` shows what each machine is missing. It exits 0 even then, so read its output.
- A machine with other versions of the tools isn't used when there is no terminal to ask on. The output says so, and gives
  the ID for `--accept-mismatch ID`.
- `xdis view` needs a terminal. Use `xdis status --json`.

## Reading the result

| Code | Meaning |
|---|---|
| 0 | No file is failed. Each was converted, or skipped for a reason that the output gives |
| 1 | Some files failed, now or in an earlier run, or the run couldn't start |
| 2 | Wrong command, job file or settings |
| 3 | No usable machine |
| 20 | Interrupted. The same command goes on |

`xdis runs`, `xdis status` and `xdis failures` take `--json`. `status` has `state`, `running`, `units` with a count for each
state, and `failures` with a `path` and an `error` for each:

```console
$ xdis status --json 2>/dev/null | grep -o '"state":"[a-z]*"'
"state":"completed"
```

`xdis failures` lists those of every run. `--progress=json` reports a run as it goes, on stderr.

## Ask first

| Command | What it does | Preview |
|---|---|---|
| `xdis run ... --in-place` | Replaces the originals, without a backup | None. Prefer `--output DIR` |
| `xdis run`, `xdis av1`, `xdis ladder` | Uses every machine in the settings, or each `--host`, for a long time | `xdis av1 --dry-run` |
| `xdis clean RUN --abandon` | Gives up a run that could go on | `xdis status RUN` |

Runs belong to the whole account. Only clean those that you started.

## When it fails

| Message | Do this |
|---|---|
| `could not run ...` | Install that tool on the machine it names, then `xdis doctor` |
| `files failed before and are left alone` | See `xdis failures`, then `--retry-failures` |
| `pass --yes to clean` | Ask the person, then add `--yes` |

More: `man xdis`, and [the guide](../../tools/xdis/README.md).

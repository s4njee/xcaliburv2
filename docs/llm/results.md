# Results: exit codes, output and JSON

0 always means success. The other codes differ between tools, so don't carry one over.

## Exit codes

| Tool | Codes |
|---|---|
| `xs` | rsync's: **1** wrong command, **23** some files failed, **24** some files vanished, **25** a guard refused, **15** the other machine has another build, **20** interrupted. Downloads and disk images: **1** failed, **2** wrong command, **3** unsafe disk |
| `xc` | **1** failed, **2** wrong command, **3** not found, **4** not an archive or not supported, **5** damaged, **6** already exists or refused, **7** a warning with `--strict`, **8** unknown signer, **9** signer not allowed for this name, **10** bad signature, **130** interrupted |
| `xct` | GNU tar's: **1** something differs, or a file changed while it was read, **2** failed, 64 unknown option |
| `xq` | **1** some jobs couldn't be changed or didn't succeed, **2** wrong command, **3** refused, **66** no such job, **69** no daemon, **78** broken settings or a folder path that is too long. When it waits for one job, that job's own code, **128**+N for signal N, **124** for a timeout |
| `xt` | The command's own code. Otherwise **1** failed, **2** wrong command, **3** a time over 24 hours away without `-y`, **20** interrupted, **124** stopped by `-k` |
| `xon` | The highest code of all machines, **2** wrong command, **20** interrupted |
| `xd` | **1** a command failed, or a listed file doesn't exist, **2** wrong command, **20** interrupted |
| `xdis` | **1** some files failed, **2** wrong command or settings, **3** no usable machine, **20** interrupted: the same command resumes |
| `xsum` | **1** something differs, or a signature doesn't match, **2** wrong command. It couldn't check: **3** output exists, **20** interrupted, **65** damaged list or key, **66** no such file, **69** other machine not reached, **74** read or write failed, **75** try again, **77** no permission |
| `xsend` | **1** failed, **2** wrong command, **3** the file exists there, **20** interrupted |
| `xdu` | **1** some folders couldn't be read, **2** wrong command, **20** interrupted, **64** to **78** other failures |
| `xnet` | **1** some pairs of machines failed, or `path` didn't reach the host, **2** wrong command, **68** unknown host, **69** not available on this system, or the other machine not reached, **78** broken `hosts.toml` |
| `xxbackup` | **1** failed or wrong password, **3** some files failed, or `plan diff` found changes |
| `xsh` | The command's own code, 128+N for signal N, 255 when `xsh` itself failed |
| `xv` | 1 wrong command or failed, 2 machine not reached, 3 pairing refused, 4 the machine's identity changed, 5 denied, 6 no common video format, 7 connection lost, 10 the other machine couldn't capture |
| `xcalibur` | The tool's own code. Otherwise 1 a link was skipped, 2 wrong command, 126 the tool didn't start |

Four that are easy to misread:

- **`xq COMMAND` exits 0 when the job is queued.** It says nothing about the job itself. Use `xq -w COMMAND`
  or `xq wait JOB`.
- **`xdis run` exits 0 on a rerun although files failed before.** It leaves them alone. `xdis status --json` counts them.
- **`xs diff`, `xc diff`, `xc grep` and `xc find` exit 1 for an ordinary answer:** there are differences, or
  nothing matched.
- **`xs FOLDER DEST` without `-a` or `-r` copies nothing and exits 0.**

## Where output goes

Data goes to stdout. Progress, warnings and errors go to stderr. So `xc list a.zip > names.txt` holds
only names. Progress displays turn themselves off when stderr isn't a terminal. `NO_COLOR=1` turns off
colour. `xc` and the other tools never open a pager when stdout isn't a terminal.

`xon` is different: without `--prefix`, it prints both streams of each machine to stdout, under the
machine's name.

## Two kinds of JSON

**`--json` gives the answer** as one document on stdout. These have it: most `xc` subcommands,
`xq list`, `xq show`, `xq hosts`, `xq stats`, `xs diff`, `xsum diff`, `xdis runs`, `xdis status`, `xdis failures`,
`xdis plan`, `xdis report`, `xnet`, `xtop`.
`xdu -o -` prints a scan in ncdu's JSON.

**`--progress=json` reports how a job went**, as one JSON object per line on stderr. These have it: `xs`,
`xc`, `xct`, `xd`, `xdis run`, `xdis av1`, `xsum`, `xt`, `xq wait`, `xdu -o`. `xon` writes the same lines to
stdout, with the output of each machine in them.

The last line has `"type":"done"` with `exit_code` and `success`. A line with `"type":"error"` has a stable
`code` and a `message`:

```console
$ xc list --progress=json missing.zip 2>&1 | grep '"type":"error"'
{"type":"error","tool":"xc",..."code":"io","message":"...missing.zip...}
```

If there is no `done` line, the program was killed. Skip lines that aren't JSON: `ssh` and other helpers
may write to the same place. All the fields are in [events.md](../events.md).

## Deciding whether it worked

1. Check the exit code. In a pipeline, use `set -o pipefail`, or you see only the last command's code.
2. If it isn't 0, look it up above, and read stderr. A line with `hint:` names what to try.
3. For a partial failure (`xs` 23, `xdis` 1, `xq wait` 1), find out *which* items failed before you run
   anything again. `xs` names them on stderr, `xdis failures` lists them, and `xq list --state failed` does.
4. Don't retry the same command more than once without a reason that it would now work.

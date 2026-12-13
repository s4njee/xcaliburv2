<div align="center">

# xq

**A job queue for long commands.**<br>
Put `xq` in front of a command and it runs in the background, keeps its output, and survives your
terminal.

[![CI](https://img.shields.io/github/actions/workflow/status/s4njee/xcaliburv2/ci.yml?branch=main&style=flat-square&logo=github&label=suite%20CI)](https://github.com/s4njee/xcaliburv2/actions/workflows/ci.yml)
[![Version](https://img.shields.io/badge/version-0.1.0-DC143C?style=flat-square)](Cargo.toml)
[![Rust](https://img.shields.io/badge/Rust-1.100%20%C2%B7%202024%20edition-b7410e?style=flat-square&logo=rust&logoColor=white)](../rust-toolchain.toml)
[![Platform](https://img.shields.io/badge/platform-Linux%20%C2%B7%20macOS%20%28partial%29-555?style=flat-square&logo=linux&logoColor=white)](#limits)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue?style=flat-square)](#license)
<br>
[![SQLite](https://img.shields.io/badge/queue-SQLite%20WAL-003B57?style=flat-square&logo=sqlite&logoColor=white)](#how-it-works)
[![systemd](https://img.shields.io/badge/systemd-socket%20activation-30D475?style=flat-square&logo=systemd&logoColor=white)](#start-with-systemd)
[![Remote jobs](https://img.shields.io/badge/remote%20jobs-over%20ssh-e67e22?style=flat-square)](#run-on-another-machine)
[![Last commit](https://img.shields.io/github/last-commit/s4njee/xcaliburv2?path=xq&style=flat-square&color=2ea44f)](https://github.com/s4njee/xcaliburv2/commits/main/xq)

[Install](#install) ·
[Quick start](#quick-start) ·
[Guide](#guide) ·
[Commands](#commands) ·
[Configuration](#configuration) ·
[How it works](#how-it-works) ·
[Limits](#limits) ·
[Plan](plan.md)

</div>

---

```console
$ xq -n talk ffmpeg -i talk.mkv talk.mp4     # queue it
$ xq --after talk rsync -a talk.mp4 nas:/videos/
$ xq                                         # see the queue
ID  NAME  STATE             START           TIME  COMMAND
1   talk  running           today 21:12:46  4:10  ffmpeg -i talk.mkv talk.mp4
2   -     queued (after 1)  -               -     rsync -a talk.mp4 nas:/videos/
$ xq log talk -f                             # follow its output
```

- **Nothing to set up.** The first command starts a small daemon for your user.
- **Order.** Priorities, dependencies, start times, and groups that each run a set number of jobs.
- **Recovery.** The queue is on disk. Jobs can time out and retry, and a crash doesn't lose the queue.
- **Scripts.** `xq -w` exits as the job did. `--json` and `xq events` give you the rest.
- **Other machines.** `--on HOST` runs a job over ssh.

xq is part of the [xcalibur](../README.md) suite.

## Install

You need Rust 1.100 (the repository pins it) and a C compiler, which builds the bundled SQLite.

```sh
git clone https://github.com/s4njee/xcaliburv2
cd xcaliburv2
cargo install --locked --path xq
```

Man pages are in [`man/`](../man) and completions for bash, zsh and fish in
[`completions/`](../completions). xq is also in the suite's single binary, as `xcalibur xq`
([docs/portable.md](../docs/portable.md)).

## Quick start

```sh
xq make -j8 release                 # queue a command
xq -s 'gzip -9 *.log && ls'         # -s: a shell line, with globs, pipes and &&
xq -n nightly ./build.sh            # give it a name
xq -w make test                     # wait for it, and exit with its exit code
xq -f ./deploy.sh                   # the same, showing its output
xq -j 4                             # run four jobs at once (the default is one)
xq -- log 3                         # run a program called "log", not xq's own command
```

A job runs in the folder you queued it from, with the environment you had then. `-e NAME=VALUE`
sets one more variable. On a pipe, xq prints only the new job's id: `id=$(xq ./long.sh)`.

## Guide

### Refer to jobs

Commands that take jobs accept any of these, and lists such as `12,talk`:

| Write | For |
|---|---|
| `12` | job 12 |
| `talk` | the job named `talk` |
| `last` | the newest job |
| `3-7` | jobs 3 to 7 |
| `@encode` | every job in the group `encode` |

Only one unfinished job can have a name. Once it has finished, you can use the name again.

### See the queue

```sh
xq                             # the queue, and jobs that finished in the last day
xq --all                       # every job
xq --state failed,timed_out    # only these states
xq --since 2d                  # everything that finished in the last two days
xq list -g encode              # one group
xq --format id,name,state,cmd  # choose the columns
xq -W                          # redraw every 2 seconds
xq show nightly                # one job: times, attempts, and why it is waiting
xq show nightly --env-diff     # how its environment differs from your shell's
xq log nightly -n 20           # the last 20 lines of its output
```

### Set the order

```sh
xq -p 10 ./urgent.sh             # a higher priority starts first (the default is 0)
xq --now ./quick.sh              # start at once, ignoring slots and pauses
xq --at 02:00 ./backup.sh        # not before 2 am; also 'in 30m' or 'fri 17:00'
xq --after 12,talk ./merge.sh    # after both succeed
xq --after-any 12 ./cleanup.sh   # after 12 ends, however it ended
xq first 47                      # move a queued job to the front
xq move 47 --before 45           # or next to another one
```

If a job fails, the jobs queued with `--after` it become `blocked`, and so do the jobs after
those. Restart the failed job first, then the blocked ones.

### Use groups

```sh
xq -g encode x265 in.y4m         # a group is made when first used, with one slot
xq -j encode=2                   # let it run two at once
xq pause -g encode               # start no more of its jobs
```

Each group has its own slots, so a pile of encodes doesn't hold up your other jobs.

### Handle failures

```sh
xq --timeout 2h ./sync.sh                         # stop it after two hours
xq --retry 3 --retry-delay 30s ./fetch.sh         # up to four attempts, 30 s apart
xq --retry 5 --backoff ./flaky.sh                 # wait 1 s, 2 s, 4 s… up to an hour
xq --retry 3 --retry-on 75,signal,timeout ./x.sh  # only for these endings
xq --retry-interrupted ./safe-to-repeat.sh        # run it again if the daemon stops
```

Stopping a job sends SIGTERM to its whole process group, then SIGKILL after 10 seconds. `xq show`
lists how each attempt ended.

### Hooks and notifications

```sh
xq --on-success 'cp out.mp4 ~/done/' ./render.sh
xq --on-failure 'echo "$XQ_COMMAND: $XQ_EXIT" >> ~/failures' ./nightly.sh
xq --notify ./long.sh            # a desktop notification, unless xq.toml says otherwise
```

`--on-finish` runs however the job ends. Hooks run once, after the last retry, with `/bin/sh` in
the job's folder. They get the job's environment and `XQ_ID`, `XQ_NAME`, `XQ_STATE`, `XQ_EXIT`,
`XQ_SIGNAL`, `XQ_GROUP`, `XQ_COMMAND`, `XQ_LOG` and `XQ_DURATION_MS`. Their output goes into the
job's log, and a hook is stopped after a minute.

### Run on another machine

```sh
xq --on apollo make -j32         # a host from ~/.config/xcalibur/hosts.toml
xq --on any ./render.sh          # the remote host with the most free slots
xq --on @gpu ./train.sh          # a group of hosts
```

[docs/hosts.example.toml](../docs/hosts.example.toml) shows the file. The job runs over plain ssh
in the same folder path, which must already exist there; xq copies no files. It gets the host's
login environment and your `-e` variables. A host runs as many jobs as its `slots`, or one. The
daemon reads `hosts.toml` when it starts, so run `xq shutdown` after changing it.

### Start with systemd

This is optional. With it, systemd starts the daemon when you first use xq after a login.

```sh
xq service install -n            # only show the units
xq service install               # install and enable the socket
xq service uninstall
```

## Commands

| Command | What it does |
|---|---|
| `xq CMD`, `xq add CMD` | Queue a command |
| `xq`, `xq list` | Show the queue |
| `xq show JOB` | Show everything about one job (`--env`, `--env-diff`, `--json`) |
| `xq log JOB` | Print its output (`-f` to follow, `-n N` for the last lines) |
| `xq wait [JOBS]` | Wait for jobs, or for everything queued and running |
| `xq pause [JOBS]` | Start no new jobs. With jobs, freeze those (SIGSTOP) |
| `xq resume [JOBS]` | Undo `pause` |
| `xq kill JOBS` | Stop running jobs and cancel queued ones (`--all`: every running job) |
| `xq restart JOBS` | Queue finished jobs again |
| `xq remove JOBS` | Forget jobs that aren't running, and delete their logs |
| `xq clean` | Remove succeeded jobs (`--all`: every finished one) |
| `xq first`, `move`, `bump`, `priority` | Reorder the queue |
| `xq events` | Print each change as it happens (`--json`) |
| `xq shutdown` | Stop the daemon (`--force` if jobs are running) |
| `xq service` | Install or remove the systemd units |

`xq COMMAND --help` lists every option.

### Exit codes

When you wait for one job (`-w`, `-f`, `xq wait JOB`, `xq log JOB -f`), xq exits with the job's own
code, 128+N for signal N, or 124 for a timeout. Otherwise:

| Code | Meaning |
|---:|---|
| 0 | It worked |
| 1 | Some jobs couldn't be changed, or didn't succeed |
| 2 | A mistake in the command line |
| 3 | Refused: the name is in use, the job isn't queued, or jobs are still running |
| 66 | No such job |
| 69 | The daemon couldn't be reached |
| 76 | The daemon's reply made no sense |
| 78 | A problem in the configuration |

## Configuration

`~/.config/xcalibur/xq.toml` is optional. Changes apply without a restart.

```toml
[hooks]                          # for every job, after the job's own hooks
on_failure = "echo \"$XQ_ID $XQ_COMMAND\" >> ~/xq-failures"

[notify]
to = ["desktop", "ntfy:https://ntfy.sh/my-topic"]
when = ["failed", "longer:10m", "succeeded@encode"]

[env]
exclude = ["*TOKEN*", "AWS_*"]   # never save these variables
```

- **`to`** takes `desktop`, `ntfy:URL`, `webhook:URL`, `mail:ADDRESS` and `command:SHELL LINE`.
  They use `notify-send`, `curl` and `sendmail`.
- **`when`** takes `failed`, `succeeded`, `killed`, `finished` and `longer:DURATION`, each with an
  optional `@GROUP`. Use `--notify` for a single job.
- **`exclude`** keeps variables out of the database. A job gets them from the daemon's environment
  when it starts. Anything you set with `-e` is always saved.

| Variable | What it changes |
|---|---|
| `XCAL_XQ_CONFIG` | The configuration file |
| `XCAL_XQ_DIR` | One folder for the queue, logs and socket |
| `XCAL_XQ_LOG_MAX` | Output kept per job: `16M` by default |
| `XCAL_SSH` | The ssh client |

| Path | Contents |
|---|---|
| `~/.local/state/xcalibur/xq/xq.db` | The queue |
| `~/.local/state/xcalibur/xq/logs/` | Each job's output |
| `~/.local/state/xcalibur/xq/daemon.log` | The daemon's own messages |
| `$XDG_RUNTIME_DIR/xcalibur/xq.sock` | The socket |

### Privacy

The queue holds each job's environment, which often includes secrets. The database and logs are
readable only by you, and the daemon refuses other users. `xq show --env` hides values whose names
look secret (`*TOKEN*`, `*PASSWORD*`, `*_KEY` and similar) unless you add `--reveal`.

## How it works

```
 xq CMD, xq, xq log …          daemon (one per user)
 ┌────────┐  JSON over a       ┌───────────────────────────────────────┐
 │ client │ ◀── Unix socket ──▶│ scheduler ──▶ job (its own session)   │
 └────────┘                    │     │          └─ output ──▶ log file │
                               │     ▼                                 │
                               │  xq.db (SQLite)   hooks, notifications│
                               └───────────────────────────────────────┘
```

- **The daemon** is the only writer. It wakes when a client changes something, a job ends, or a
  start time, retry or timeout is due.
- **The database** runs in WAL mode with full syncs. Commands, folders and variables are stored as
  bytes, so names that aren't UTF-8 still work.
- **Jobs** run in sessions of their own, so pausing or killing one reaches everything it started.
- **Logs** hold stdout and stderr together. Past the limit, the oldest output is dropped.

```
queued ──▶ running ◀──▶ paused
   │          │
   │          ├──▶ succeeded, failed, timed_out, killed
   │          └──▶ interrupted    the daemon stopped while it ran
   ├──▶ blocked                   a job it needed didn't succeed
   └──▶ killed                    cancelled before it started
```

A failed or timed-out job with retries left goes back to `queued`. So does an interrupted job added
with `--retry-interrupted`. Other interrupted jobs are not run again by themselves, because half of
their work may be done.

| File | What is in it |
|---|---|
| [`src/lib.rs`](src/lib.rs) | The command line and everything the client prints |
| [`src/daemon.rs`](src/daemon.rs) | The scheduler, processes and requests |
| [`src/ledger.rs`](src/ledger.rs) | The database and job states |
| [`src/logs.rs`](src/logs.rs) | Capped logs and following them |
| [`src/notify.rs`](src/notify.rs) | Hooks and notifications |
| [`src/remote.rs`](src/remote.rs) | Jobs over ssh |
| [`src/service.rs`](src/service.rs) | The systemd units |
| [`src/proto.rs`](src/proto.rs), [`config.rs`](src/config.rs), [`paths.rs`](src/paths.rs) | Messages, `xq.toml`, file locations |

## Limits

- **Remote jobs** don't copy files to or from the host. If the daemon crashes, a remote job may
  keep running there, and xq won't find it again.
- **macOS** builds, but crash recovery is Linux only: a job can outlive a daemon that crashed.
  Desktop notifications and `xq service` also need Linux tools.
- **Repeating jobs** and long-running services aren't here yet. [plan.md](plan.md) has what comes
  next.

## Develop

From the repository's root:

```sh
cargo build -p xq
cargo test -p xq
cargo clippy -p xq --all-targets -- -D warnings
scripts/gen-docs.sh              # after changing the command line: man pages and completions
```

The tests in [`tests/queue.rs`](tests/queue.rs) each start a real daemon in a temporary folder.

## License

[MIT](../LICENSE-MIT) or [Apache 2.0](../LICENSE-APACHE), at your option.

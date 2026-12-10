# xq

A job queue for long commands. `xq CMD` queues a command, and a per-user daemon runs the
queue in the background: one job at a time, or as many as you allow. Each job keeps its output.
Jobs survive the terminal that added them, can wait for one another, and can run on another
machine from `hosts.toml`. The stories are the suite plan's E6.1 (XQ-1 to XQ-8); [plan.md](plan.md)
is the plan to grow it into a full process manager.

```sh
xq ffmpeg -i talk.mkv -c:v libx265 talk.mp4
xq --after 1 rsync -a talk.mp4 nas:videos/
xq                      # the queue
xq log 1 -f             # follow job 1's output
```

## Use it

### Queue commands

```sh
xq make -j8 release                 # the command, word for word
xq -s 'gzip -9 *.log && ls'         # -s: one line for /bin/sh (globs, pipes, &&)
xq -l nightly ./build.sh            # a label, shown in the queue
id=$(xq ./long.sh)                  # on a pipe, xq prints only the new id
xq -- log 3                         # a program named like a subcommand: after --
```

Anything that is not one of xq's subcommands is queued: `xq CMD` is short for `xq add CMD`, and
the options before the command are `add`'s. To queue a program named `log`, `kill` or another
subcommand, put `--` before it (or write `xq add log`).

A job runs in the folder you added it from, with the environment you had then: the same `PATH`,
the same variables, even if you change them or close the terminal afterwards. `-e NAME=VALUE`
sets one more variable for that job.

### See the queue

```
$ xq
ID  STATE             START           TIME    COMMAND
1   succeeded         today 21:12:45  1.0 s   sh -c 'echo hello; sleep 1'
2   failed (3)        today 21:12:46  0.00 s  two: ./check.sh
3   blocked           -               -       ./publish.sh
4   running           today 21:12:46  4:10    ffmpeg -i talk.mkv talk.mp4
5   queued (after 4)  -               -       rsync -a talk.mp4 nas:videos/
6   queued (at 02:00) -               -       ./backup.sh
```

`xq list` is the same. `--json` prints it for scripts. `-v` also shows the groups and how busy
each host is.

### Read output

```sh
xq log 4        # everything kept so far
xq log 4 -n 20  # the last 20 lines
xq log 4 -f     # keep printing until the job ends (Ctrl-C stops reading, not the job)
```

stdout and stderr go into one log, in the order they were written. Each job keeps at most 16 MiB
(`XCAL_XQ_LOG_MAX=64M` to change it). When a job writes more, the newest output is kept and the
log starts with `[xq: earlier output was not kept]`.

### Control jobs

| Command | What it does |
|---|---|
| `xq pause` | Stop starting new jobs. Running jobs go on. `-g NAME` for one group |
| `xq resume` | Start jobs again |
| `xq pause 4` | Freeze running job 4 (SIGSTOP to its whole process group) |
| `xq resume 4` | Let it go on (SIGCONT) |
| `xq kill 4` | SIGTERM, then SIGKILL after 10 seconds. A queued job is marked `killed` and never starts |
| `xq kill --all` | Every running job |
| `xq restart 2` | Queue a finished job again, with its original folder and environment |
| `xq remove 2` | Forget a job that is not running, and delete its log (`rm` for short) |
| `xq clean` | Remove succeeded jobs. `--all`: every finished one |
| `xq wait [IDS]` | Block until those jobs (default: all queued and running ones) end |

`xq wait 4` exits with job 4's own exit code, so `xq wait 4 && notify-send done` works.

### Run several at once

```sh
xq -j 4                # four jobs at once in the default group
xq -g encode x265 ...  # a job in the group "encode" (made on first use, 1 slot)
xq -j encode=2         # two encodes at once, beside the default group's four
xq pause -g encode     # hold the encodes; other groups go on
```

Each group has its own slots, so a pile of encodes never holds up a quick job in another group.

### Order and time

```sh
xq --after 12 ./publish.sh      # after job 12 succeeds; blocked if it fails
xq --after 12,13 ./merge.sh     # after both
xq --after-any 12 ./cleanup.sh  # after 12 ends, however it ended
xq --at 02:00 ./backup.sh       # not before 2 am
xq --at 'in 30m' ./retry.sh     # or after a delay
```

Times are read as the rest of the suite reads them (x-time): `02:00` is the next 2 am, `tomorrow
9:00`, `fri 17:00`, `2026-12-24 18:00`, `in 2h`. A repeat (`every 1h`) is xt's job:
`xt every 1h -x xq CMD`.

When a dependency fails, is killed, or is itself blocked, the jobs after it become `blocked`, and
the jobs after those too. Restart the failed job and then the blocked ones once it has succeeded.

### Survive restarts

The queue is on disk. If the daemon stops while jobs are running (a crash, a reboot, `xq
shutdown --force`), the next daemon marks those jobs `interrupted` and does not rerun them, since
a half-finished command may not be safe to start again. Add a job with `--retry-interrupted` when
it is safe, and it is queued again instead.

### Run on another machine

```sh
xq --on apollo make -j32  # a host named in ~/.config/xcalibur/hosts.toml
xq --on any ./render.sh   # the remote host with the most free slots
xq --on @gpu ./train.sh   # any x-hosts selector: @group, a,b, all,-zeus
```

The job runs over ssh, in the same folder on that machine, so the folder must exist there (a
shared or mirrored tree). It gets the host's own login environment and the `-e` variables, not
your local environment. A host runs as many xq jobs at once as its `slots` in hosts.toml
(default 1). A job whose hosts are all full waits in the queue. `kill`, `pause` and `resume`
reach the process on the host.

### Start it with the session (systemd)

You never need to start the daemon: the first `xq` command starts it if nothing answers. To have
systemd own it instead (socket activation: it starts on first use and after every reboot):

```sh
xq service install       # writes ~/.config/systemd/user/xq.{socket,service}, enables the socket
xq service install -n    # only print the units
xq service uninstall
```

`xq shutdown` stops the daemon. It refuses while jobs are running unless you add `--force`.

## How it works

```
 clients (xq add, xq, xq log …)          xq daemon (one per user)
                                        ┌────────────────────────────────────────────┐
 one JSON request  ───── socket ──────▶ │ client threads:  answer, change the ledger │
 one JSON reply    ◀──────────────────  │ scheduler:       start what may start      │
                                        │ per job:         a waiter (exit status)    │
                                        │                  a log copier (output)     │
                                        └───────┬───────────────────────┬────────────┘
                                                ▼                       ▼
                                      xq.db (SQLite, WAL)     logs/<id>.log (+ .log.1)
```

**The client** (`src/lib.rs`) parses the command line, connects to the socket, sends one request
as a line of JSON and prints the reply. If nothing answers, it starts `xq daemon` in a session of
its own (so it outlives the terminal), with its output in `daemon.log`, and connects again. `xq
log -f` reads the log file directly and asks the daemon only whether the job has ended.

**The daemon** (`src/daemon.rs`) is the only writer of the queue. It listens on its own socket,
or on the one systemd passes (`LISTEN_FDS`). Every change goes through one lock: the ledger and
the table of running processes change together.

**The ledger** (`src/ledger.rs`) is one SQLite database with xdis-ledger's rules. It is opened by
`xdis_ledger::open_database`: WAL mode, `synchronous=FULL`, foreign keys on, and numbered
migrations in `user_version`. A job's row holds its command (argv as bytes), folder, environment,
group, dependencies, time, state, exit code or signal, pid, and the pid's start time. Bytes stay
bytes: a filename that is not UTF-8 reaches the command unchanged.

**The scheduler** wakes when a client changes something, when a job ends, or when a scheduled
job's time comes (otherwise once a minute). Each pass:

1. Marks `blocked` every queued job whose dependency ended without success (unless
   `--after-any`). It repeats until nothing changes, so a chain blocks all the way down.
2. Walks the queued jobs in id order and starts each one whose time has come, whose dependencies
   have finished, whose group is not paused and has a free slot, and, with `--on`, which has a
   host with a free slot.
3. Sleeps until the earliest `--at` time, or until woken.

A job that cannot start yet does not stop the jobs behind it. A full group or host waits; other
groups go on.

**A job's process.** The daemon forks the command with the saved folder and environment, with
stdin from `/dev/null` and stdout and stderr on one pipe. It runs in a new session, so `kill` and
`pause` signal the whole process group: a shell script's children stop too. On Linux it also
gets `PR_SET_PDEATHSIG`, so it is told to stop if the daemon dies, and is never left running
unseen. A log thread copies the pipe into the log. A waiter thread records the exit:
`succeeded` for 0, `killed` if `xq kill` asked, otherwise `failed` with the code or signal.

**States**

```
 add ──▶ queued ──▶ running ──▶ succeeded | failed | killed
          │  ▲        │  ▲
          │  │        ▼  │   xq pause ID / xq resume ID
          │  │       paused
          │  │
          │  └──── xq restart (from any finished state)
          ├──▶ blocked       a dependency did not succeed
          └──▶ killed        xq kill before it started

 running or paused when the daemon stops ──▶ interrupted, or queued with --retry-interrupted
```

**Logs** (`src/logs.rs`). A writer keeps at most half the cap in `<id>.log`. When that is full it
becomes `<id>.log.1`, replacing the older one (and leaving a marker that output was dropped), and
a new `<id>.log` starts. Reading joins the two, so between half and all of the cap of the newest
output is always there, and writing never copies or truncates a file. `xq log -f` follows a log
by inode, so it reads on across a rotation without losing or repeating bytes. Lines that xq
itself adds, such as `[xq: blocked: job 2 did not succeed]`, go into the same log.

**Recovery** (XQ-6). On start the daemon looks for jobs the ledger says are running or paused. If
the old process is still alive, it is killed: the pid is checked against its start time in
`/proc`, so a new process that reused the pid is never touched. The job then becomes
`interrupted`, or `queued` again with `--retry-interrupted`. `xq shutdown --force` and `systemctl
--user stop xq` lead to the same result.

**Remote jobs** (`src/remote.rs`, XQ-7). For `--on`, the scheduler picks a host from hosts.toml
(x-hosts), runs ssh through x-hosts' private config and shared connection, and treats the ssh
process as the job. The remote shell prints `xq-pid <pid>` as its first line, which xq reads and
keeps out of the log. It then starts a session of its own (`setsid -w`, so ssh lasts as long as
the job) and `exec`s the command in the same folder. `kill` and `pause` run `kill -SIG -- -pid`
on the host through a second ssh. The job's exit code comes back as ssh's.

**`--at`** (XQ-8) is a column in the ledger. The scheduler treats a job whose time has not come
like one that is waiting for a dependency.

## Files and settings

| | |
|---|---|
| `~/.local/state/xcalibur/xq/xq.db` | the queue (SQLite, WAL) |
| `~/.local/state/xcalibur/xq/logs/<id>.log` | each job's output |
| `~/.local/state/xcalibur/xq/daemon.log` | the daemon's own messages, when a client started it |
| `$XDG_RUNTIME_DIR/xcalibur/xq.sock` | the socket (in the state folder when there is no runtime folder) |
| `~/.config/xcalibur/hosts.toml` | the hosts `--on` can name (`slots` per host) |
| `XCAL_XQ_DIR` | one folder for all of the above but hosts.toml (the tests use it) |
| `XCAL_XQ_LOG_MAX` | output kept per job: `16M` by default; bytes, or K, M, G |
| `XCAL_SSH` | the ssh client (the suite's setting) |

Exit codes follow the suite (x-term): 0 ok; 1 some of the named jobs could not be changed, or a
job waited for did not succeed; 2 usage; 3 refused (`shutdown` with jobs running); 66 no such
job; 69 the daemon could not be reached or started; 76 a garbled reply.

`xq` is also in the multicall binary (docs/portable.md): `xcalibur xq ...` or a link named `xq`.

## Build and test

```sh
cargo build -p xq
env -u CI -u GITHUB_ACTIONS cargo test -p xq
```

The tests in `tests/queue.rs` each start a real daemon in a temporary folder: ordering, slots
and groups, dependencies and blocking, pause, kill, restart and remove, SIGSTOP on a running job,
interrupted and retried jobs across a daemon restart, the log cap and `-f`, `--at`, and remote
jobs through a stand-in for ssh (`XCAL_SSH`) with `--on HOST`, `--on any` and remote kill. The
man pages and completions are checked against the command line (`scripts/gen-docs.sh`).

## Not done yet

- **Inputs and outputs for remote jobs (XQ-7).** A remote job runs in the same folder path and
  copies nothing. The plan wants xs-engine to send inputs and fetch outputs, and xdis's worker
  protocol in place of a plain ssh command.
- **Remote recovery.** After a daemon crash, a remote job's process on its host is not found
  again. A graceful shutdown stops it.
- **macOS.** It builds, but recovery's pid check and `PR_SET_PDEATHSIG` are Linux only, and the
  tests read `/proc`. On macOS a job is not told to stop when the daemon dies.
- **`--progress=json` events** (plan.md §5.2) for `xq log -f` and `wait`.
